#!/bin/sh
# Joins the checksum fragments of a release's builds (ci/release-job.sh writes
# dist/release/<platform>.sha256: the archive first, then every file inside it as <platform>/<path>)
# into the lists a GitHub release attests and publishes (.github/workflows/release.yml), after it
# checked them: every platform of RELEASE_PLATFORMS has its fragment and its archive, each archive's
# SHA-256 matches its line, and the fragments name 5 archives and 12 files, the 17 subjects.
#   SHA256SUMS                       the archives, for `sha256sum -c`
#   CodeView-<version>.files.sha256  the files inside them
#   subjects.sha256                  both, the subjects of the attestation (actions/attest)
# The version is the tag's in release mode (GITHUB_REF_TYPE tag) and the archives' in a dry run.
# Writes version=<version> to $GITHUB_OUTPUT and the lists to $GITHUB_STEP_SUMMARY when they are
# set. Needs no cargo.
# Usage: release-manifest.sh [<folder>]   (default dist/release)
set -eu
. "$(dirname "$0")/release-env.sh"
dir="${1:-dist/release}"
expected_archives=5
expected_files=12

fail() {
    echo "release-manifest: $*" >&2
    exit 1
}

is_sha256() {
    [ "${#1}" -eq 64 ] || return 1
    case "$1" in *[!0-9a-f]*) return 1 ;; esac
}

[ -d "$dir" ] || fail "no folder $dir"

# The archive names around the version: release_archive gives CodeView-<version>-<label>.zip.
if [ "${GITHUB_REF_TYPE:-}" = tag ]; then
    tag="${GITHUB_REF_NAME:?Name the tag in GITHUB_REF_NAME.}"
    version="${tag#v}"
else
    first="${RELEASE_PLATFORMS%% *}"
    template="$(release_archive @V@ "$first")"
    prefix="${template%%@V@*}"
    suffix="${template#*@V@}"
    version=
    for f in "$dir/$prefix"*"$suffix"; do
        [ -f "$f" ] || continue
        [ -z "$version" ] || fail "more than one $prefix<version>$suffix in $dir"
        version="${f##*/}"
        version="${version#"$prefix"}"
        version="${version%"$suffix"}"
    done
    [ -n "$version" ] || fail "no archive $prefix<version>$suffix in $dir to read the version from"
fi
case "$version" in "" | *[!0-9A-Za-z.+-]*) fail "unusable version: $version" ;; esac

sums="$dir/SHA256SUMS"
files="$dir/CodeView-$version.files.sha256"
subjects="$dir/subjects.sha256"
work="$dir/.manifest.tmp"
rm -rf "$work"
mkdir "$work"
trap 'rm -rf "$work"' EXIT
: > "$work/sums"
: > "$work/files"

archives=0
inner=0
for platform in $RELEASE_PLATFORMS; do
    archive="$(release_archive "$version" "$platform")"
    fragment="$dir/$platform.sha256"
    [ -f "$fragment" ] || fail "$platform: no fragment $fragment"
    [ -f "$dir/$archive" ] || fail "$platform: no archive $dir/$archive"
    line_no=0
    while IFS= read -r line || [ -n "$line" ]; do
        line_no=$((line_no + 1))
        # sha256sum escapes a name with a backslash or a line break and marks the line with a
        # leading backslash; no subject may need that.
        case "$line" in '\'*) fail "$fragment:$line_no: an escaped name" ;; esac
        hash="${line%%  *}"
        name="${line#*  }"
        [ "$hash" != "$line" ] && [ -n "$name" ] || fail "$fragment:$line_no: not '<sha256>  <name>'"
        is_sha256 "$hash" || fail "$fragment:$line_no: not a SHA-256: $hash"
        if [ "$line_no" -eq 1 ]; then
            [ "$name" = "$archive" ] || fail "$fragment:1: names $name, expected the archive $archive"
            actual="$(sha256sum < "$dir/$archive")"
            actual="${actual%% *}"
            [ "$actual" = "$hash" ] || fail "$archive: SHA-256 $actual, its fragment says $hash"
            printf '%s  %s\n' "$hash" "$name" >> "$work/sums"
            archives=$((archives + 1))
        else
            case "$name" in
                "$platform"/?*) ;;
                *) fail "$fragment:$line_no: names $name, expected $platform/<path>" ;;
            esac
            printf '%s  %s\n' "$hash" "$name" >> "$work/files"
            inner=$((inner + 1))
        fi
    done < "$fragment"
    [ "$line_no" -gt 0 ] || fail "$fragment is empty"
done

zips=0
for f in "$dir"/*.zip; do
    [ -f "$f" ] && zips=$((zips + 1))
done
[ "$zips" -eq "$archives" ] || fail "$dir holds $zips archives, the fragments name $archives"
[ "$archives" -eq "$expected_archives" ] || fail "$archives archives, expected $expected_archives"
[ "$inner" -eq "$expected_files" ] || fail "$inner files inside the archives, expected $expected_files"
duplicates="$(cat "$work/sums" "$work/files" | cut -c 67- | sort | uniq -d)"
[ -z "$duplicates" ] || fail "names listed twice: $duplicates"

cp "$work/sums" "$sums"
cp "$work/files" "$files"
cat "$work/sums" "$work/files" > "$subjects"
echo "release-manifest: version $version, $archives archives and $inner files, $((archives + inner)) subjects"
cat "$subjects"

if [ -n "${GITHUB_OUTPUT:-}" ]; then
    echo "version=$version" >> "$GITHUB_OUTPUT"
fi
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
        printf '### %s subjects of Code View %s\n\n```\n' "$((archives + inner))" "$version"
        cat "$subjects"
        printf '```\n'
    } >> "$GITHUB_STEP_SUMMARY"
fi
