#!/bin/sh
# Publishes dist/publish/<platform>/ as one Creative Downloads release with a depot per platform,
# each holding the one archive ci/verify-release.sh checked against GitHub's attestation.
# Creative Downloads serves a depot of exactly one file as it was uploaded, and builds an archive
# of its own for a folder of several, which no attestation covers. So before `cdl publish` every
# folder must hold exactly one file, the archive provenance.json names for the platform, with the
# SHA-256 it names; anything else stops before the publish.
# CI variables: CDL_TOKEN (masked, protected; scopes creations:read and packages:publish),
# CDL_CREATION and CDL_VARIANT (protected).
# Usage: publish-creative-downloads.sh <notes file> [<provenance.json>]   (default provenance.json)
set -eu
. "$(dirname "$0")/release-env.sh"
notes="${1:?Name the release notes file.}"
provenance="${2:-provenance.json}"
: "${CDL_TOKEN:?Set the masked, protected CI variable CDL_TOKEN.}"
: "${CDL_CREATION:?Set the CI variable CDL_CREATION.}"
: "${CDL_VARIANT:?Set the CI variable CDL_VARIANT.}"

fail() {
    echo "publish-creative-downloads: $*" >&2
    exit 1
}

[ -f "$notes" ] || fail "no notes file $notes"
[ -f "$provenance" ] || fail "no $provenance; ci/verify-release.sh writes it"

# <platform> <archive> <sha256> per line, from provenance.json.
expected="$(python3 -I -c '
import json, sys
for entry in json.load(open(sys.argv[1]))["platforms"]:
    print(entry["platform"], entry["archive"], entry["sha256"])
' "$provenance")"
[ "$(printf '%s\n' "$expected" | grep -c .)" -eq "$(printf '%s\n' $RELEASE_PLATFORMS | grep -c .)" ] ||
    fail "$provenance names other platforms than $RELEASE_PLATFORMS"

for platform in $RELEASE_PLATFORMS; do
    line="$(printf '%s\n' "$expected" | awk -v p="$platform" '$1 == p')"
    [ "$(printf '%s\n' "$line" | grep -c .)" -eq 1 ] ||
        fail "$provenance names $platform $(printf '%s\n' "$line" | grep -c .) times, expected once"
    archive="$(printf '%s\n' "$line" | cut -d' ' -f2)"
    sum="$(printf '%s\n' "$line" | cut -d' ' -f3)"
    folder="dist/publish/$platform"
    [ -d "$folder" ] || fail "no folder $folder"
    entries="$(find "$folder" -mindepth 1 | wc -l)"
    [ "$entries" -eq 1 ] || fail "$folder holds $entries entries, expected exactly the one archive $archive"
    [ -f "$folder/$archive" ] || fail "$folder does not hold $archive"
    actual="$(sha256sum < "$folder/$archive")"
    actual="${actual%% *}"
    [ "$actual" = "$sum" ] || fail "$folder/$archive has the SHA-256 $actual, $provenance names $sum"
    echo "$folder/$archive: $actual, the SHA-256 $provenance names"
done

# Creative Downloads takes one macOS depot without an architecture; it carries the universal build.
cdl -o json publish "$CDL_CREATION" --variant "$CDL_VARIANT" \
    --depot "CodeView:windows:x64=dist/publish/windows-x64" \
    --depot "CodeView:windows:arm64=dist/publish/windows-arm64" \
    --depot "CodeView:linux:x64=dist/publish/linux-x64" \
    --depot "CodeView:linux:arm64=dist/publish/linux-arm64" \
    --depot "CodeView:mac=dist/publish/macos" \
    --notes-file "$notes" --cancel-running > publish.json
cat publish.json
