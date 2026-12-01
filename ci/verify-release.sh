#!/bin/sh
# Checks GitLab's release builds against GitHub's build provenance attestation of the same tag and
# picks the bytes Creative Downloads publishes (docs/release.md, Cut a release). Job
# creative-downloads runs it after the five builds; a maintainer runs it on a workstation to compare
# a folder of GitLab-built archives with a GitHub dry run (docs/release.md, Cross-forge test).
#   1. The commit is an ancestor of origin/main (in CI the script fetches main first).
#   2. It waits for the attestation bundle asset of the GitHub release, one plain HTTPS request per
#      minute for at most wait_minutes, then fetches it, SHA256SUMS and the inner files' list.
#   3. Each platform of REPRODUCED (ci/release-env.sh): `gh attestation verify` of GitLab's own
#      archive against the bundle, pinned to the repository, the release workflow, the ref and the
#      commit, on a GitHub-hosted runner. That call is the comparison: it passes exactly when
#      GitLab's bytes are a subject of GitHub's attestation, and the subject's signed name must be
#      the platform's archive name.
#   4. Each platform of REPUBLISHED, and each one RELEASE_REPUBLISH names: GitHub's archive, verified
#      the same way; the log says whether GitLab's own archive had the same SHA-256.
#   5. When a REPRODUCED platform's bytes are no subject, GitHub's own archive of the platform is
#      verified too. Only when that one holds do the bytes differ: the run fails after every
#      platform was checked, with the inner files that differ from GitHub's list, and
#      RELEASE_REPUBLISH=<platform> (protected CI variable, space-separated, normally unset)
#      publishes GitHub's verified bytes for it instead, on one re-run. A failed verification of
#      GitHub's own bytes (a wrong signature, repository, workflow, ref, commit or subject name) has
#      no override; the message says to retry once first, since an unreachable trust root or a
#      cut-off download fails the same way.
#   6. Writes dist/publish/<platform>/<archive>, one file per platform, and provenance.json (both
#      only when every platform holds; --out names another folder for them):
#      repository, commit, ref, workflow and run as the attestation's certificate states them, the
#      bundle's address, and per platform the mode (reproduced, republished,
#      republished-by-override), the archive and its SHA-256.
# GitHub is read anonymously: the script unsets GH_TOKEN and GITHUB_TOKEN. Needs gh (pinned in
# ci/install-build-deps.sh), git, curl, sha256sum, python3.
# Usage: verify-release.sh [--version <X.Y.Z|vX.Y.Z>] [--commit <sha>] [--ref <git ref>]
#                          [--bundle <file>] [--dir <folder>] [--out <folder>] [--no-wait]
#   --version  the release; default CI_COMMIT_TAG. The GitHub release is the tag v<version>.
#   --commit   the commit GitHub must have built; default CI_COMMIT_SHA.
#   --ref      the ref the attestation must name; default refs/tags/v<version>. A dry run's
#              attestation names refs/heads/main.
#   --bundle   the attestation bundle on disk instead of the download (a dry run's artifact
#              release-manifest); SHA256SUMS, CodeView-<version>.files.sha256 and GitHub's archives
#              are read from the bundle's folder.
#   --dir      GitLab's archives and checksum fragments; default dist/release.
#   --out      where dist/publish/ and provenance.json go; default the current folder. The git
#              checks always run in the current folder, which must be a clone of this project.
#   --no-wait  one request for the bundle instead of waiting.
set -eu
. "$(dirname "$0")/release-env.sh"

# How long to wait for GitHub's release (ours). A dry run of the release workflow took 10 minutes
# (docs/release.md, Cross-forge test), less than this pipeline's checks and builds before this job.
wait_minutes=15

fail() {
    echo "verify-release: $*" >&2
    exit 1
}

version="${CI_COMMIT_TAG:-}"
commit="${CI_COMMIT_SHA:-}"
ref=
bundle_file=
dir=dist/release
out=.
wait=yes
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version) version="${2:?--version needs a value}"; shift 2 ;;
        --commit) commit="${2:?--commit needs a value}"; shift 2 ;;
        --ref) ref="${2:?--ref needs a value}"; shift 2 ;;
        --bundle) bundle_file="${2:?--bundle needs a value}"; shift 2 ;;
        --dir) dir="${2:?--dir needs a value}"; shift 2 ;;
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
ref="${ref:-refs/tags/$tag}"
[ -d "$dir" ] || fail "no folder $dir with GitLab's archives"
[ -d "$out" ] || fail "no folder $out for the output"
command -v gh > /dev/null ||
    fail "gh is not on PATH: sh ci/install-build-deps.sh gh, then put the folder that sh ci/install-build-deps.sh --path gh names on PATH"
unset GH_TOKEN GITHUB_TOKEN

base="https://github.com/$RELEASE_REPOSITORY/releases/download/$tag"
bundle_name="CodeView-$version.sigstore.json"
files_name="CodeView-$version.files.sha256"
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

# ---- 2. GitHub's release files.
github="$(mktemp -d)"
trap 'rm -rf "$github"' EXIT
if [ -n "$bundle_file" ]; then
    [ -f "$bundle_file" ] || fail "no bundle $bundle_file"
    from="$(dirname "$bundle_file")"
    cp "$bundle_file" "$github/$bundle_name"
    for name in SHA256SUMS "$files_name"; do
        [ -f "$from/$name" ] || fail "no $from/$name next to the bundle"
        cp "$from/$name" "$github/$name"
    done
    echo "GitHub's files: the bundle $bundle_file and the lists next to it."
else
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
    for name in SHA256SUMS "$files_name"; do
        curl --fail --silent --show-error --location --proto '=https' --output "$github/$name" "$base/$name" ||
            fail "the release $tag has a bundle but no $name at $base/$name"
    done
    echo "GitHub's files: $base/{$bundle_name,SHA256SUMS,$files_name}"
fi
bundle="$github/$bundle_name"

# attested <file> <archive>: passes when <file> is a subject of the bundle's attestation by the
# release workflow on the ref at the commit, under the subject name <archive>. gh finds a subject by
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

# GitHub's archive of a platform: downloaded, or from the bundle's folder. A failed download is
# tried again: the release asset of v0.1.11 answered the runner HTTP 500 on two job runs while it
# answered 200 elsewhere [observed 2026-12-01]. Attempts and delay are our own limits; the
# attestation check that follows still decides on the bytes.
github_archive() {
    if [ -n "$bundle_file" ]; then
        [ -f "$from/$1" ] || return 1
        cp "$from/$1" "$github/$1"
    else
        tries=1
        until curl --fail --silent --show-error --location --proto '=https' --output "$github/$1" "$base/$1"; do
            echo "verify-release: download of $base/$1 failed (curl exit $?, attempt $tries of ${FETCH_ATTEMPTS:-4})" >&2
            [ "$tries" -ge "${FETCH_ATTEMPTS:-4}" ] && return 1
            sleep "${FETCH_DELAY:-15}"
            tries=$((tries + 1))
        done
    fi
    printf '%s\n' "$github/$1"
}

# diagnose <platform> <archive> <GitHub's attested SHA-256>: the inner files of a platform where
# GitLab's fragment and GitHub's list differ.
diagnose() {
    echo "    GitHub's attested $2: $3"
    echo "    GitLab built:          $(sha256_of "$dir/$2")"
    fragment="$dir/$1.sha256"
    if [ ! -f "$fragment" ]; then
        echo "    no fragment $fragment to compare the inner files"
        return
    fi
    tail -n +2 "$fragment" | sort > "$github/gitlab.list"
    grep "  $1/" "$github/$files_name" | sort > "$github/github.list" || true
    cut -c 67- "$github/gitlab.list" "$github/github.list" | sort -u | while IFS= read -r name; do
        ours="$(awk -v n="$name" 'substr($0, 67) == n { print $1 }' "$github/gitlab.list")"
        theirs="$(awk -v n="$name" 'substr($0, 67) == n { print $1 }' "$github/github.list")"
        if [ "$ours" = "$theirs" ]; then
            echo "    same    $name"
        else
            echo "    differs $name  GitLab ${ours:-missing}  GitHub ${theirs:-missing}"
        fi
    done
}

# ---- 3 to 5. Each platform.
for name in ${RELEASE_REPUBLISH:-}; do
    contains "$RELEASE_PLATFORMS" "$name" ||
        fail "RELEASE_REPUBLISH names $name, which is none of $RELEASE_PLATFORMS"
done

rm -rf "$out/dist/publish" "$out/provenance.json"
records="$github/records"
: > "$records"
: > "$github/certs"
mismatched=
broken=
unread=
for platform in $RELEASE_PLATFORMS; do
    archive="$(release_archive "$version" "$platform")"
    own="$dir/$archive"
    own_sum=
    [ -f "$own" ] && own_sum="$(sha256_of "$own")"
    if contains "$REPUBLISHED" "$platform"; then
        mode=republished
    elif contains "${RELEASE_REPUBLISH:-}" "$platform"; then
        mode=republished-by-override
    elif contains "$REPRODUCED" "$platform"; then
        mode=reproduced
    else
        fail "$platform is in neither REPRODUCED nor REPUBLISHED (ci/release-env.sh)"
    fi

    if [ "$mode" = reproduced ]; then
        [ -n "$own_sum" ] || fail "$platform: GitLab built no $own"
        if attested "$own" "$archive"; then
            echo "$platform: GitLab's $archive ($own_sum) is a subject of GitHub's attestation."
            source_file="$own"
            sum="$own_sum"
        else
            # Only GitHub's own archive tells a byte difference from an attestation that holds for
            # nothing (a bad bundle, signature or identity, or an unreachable trust root).
            echo "$platform: GitLab's $archive ($own_sum) is no subject of GitHub's attestation; checking GitHub's own $archive." >&2
            if ! theirs="$(github_archive "$archive")"; then
                echo "$platform: GitHub's $archive could not be read." >&2
                unread="$unread $platform"
            elif attested "$theirs" "$archive"; then
                echo "$platform: GitHub's $archive is a subject, so the bytes differ:" >&2
                diagnose "$platform" "$archive" "$(sha256_of "$theirs")" >&2
                mismatched="$mismatched $platform"
            else
                echo "$platform: GitHub's $archive is no subject of the attestation of $signer on $ref at $commit either." >&2
                broken="$broken $platform"
            fi
            continue
        fi
    else
        if ! theirs="$(github_archive "$archive")"; then
            echo "$platform: GitHub's $archive could not be read." >&2
            unread="$unread $platform"
            continue
        fi
        if ! attested "$theirs" "$archive"; then
            echo "$platform: GitHub's $archive is no subject of the attestation of $signer on $ref at $commit." >&2
            broken="$broken $platform"
            continue
        fi
        sum="$(sha256_of "$theirs")"
        if [ -z "$own_sum" ]; then
            same="GitLab built no archive"
        elif [ "$own_sum" = "$sum" ]; then
            same="GitLab's own archive is identical"
        else
            same="GitLab's own archive differs ($own_sum)"
        fi
        echo "$platform ($mode): GitHub's $archive ($sum) is a subject of the attestation; $same."
        source_file="$theirs"
    fi
    mkdir -p "$out/dist/publish/$platform"
    cp "$source_file" "$out/dist/publish/$platform/$archive"
    printf '%s\t%s\t%s\t%s\t%s\n' "$platform" "$mode" "$archive" "$sum" "$own_sum" >> "$records"
done

if [ -n "$broken" ]; then
    rm -rf "$out/dist/publish"
    fail "the attestation does not hold for:$broken. Retry this job once first: an unreachable Sigstore trust root or a cut-off download fails the same way. If it fails again the same way, no override exists; investigate and fix forward with a new version."
fi
if [ -n "$unread" ]; then
    rm -rf "$out/dist/publish"
    fail "GitHub's archive could not be read for:$unread (from $base, or the bundle's folder with --bundle). Retry this job."
fi
if [ -n "$mismatched" ]; then
    rm -rf "$out/dist/publish"
    first="${mismatched# }"
    first="${first%% *}"
    fail "GitLab's bytes differ from GitHub's attested bytes for:$mismatched (inner files above). Investigate; or, to publish GitHub's attested bytes for a platform, set the protected CI variable RELEASE_REPUBLISH=$first (space-separated for several) for one re-run of this job and unset it afterwards."
fi

# One attestation: every verification names the same certificate values.
[ "$(sort -u "$github/certs" | grep -c .)" -eq 1 ] ||
    fail "the verifications name different certificates: $(sort -u "$github/certs")"

python3 -I - "$(head -n 1 "$github/certs")" "$records" "$tag" "$version" "$base/$bundle_name" > "$out/provenance.json" << 'EOF'
import json, sys

cert, records, tag, version, bundle = sys.argv[1:6]
repository, commit, ref, workflow, run = cert.split("\t")
platforms = []
with open(records) as lines:
    for line in lines:
        platform, mode, archive, sha256, gitlab = line.rstrip("\n").split("\t")
        platforms.append({
            "platform": platform,
            "mode": mode,
            "archive": archive,
            "sha256": sha256,
            "gitlabSha256": gitlab or None,
        })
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
