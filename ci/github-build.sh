#!/bin/sh
# Builds and packages one platform of a GitHub release (.github/workflows/release.yml): runs
# ci/release-job.sh in the image ci/checks.yml pins for the platform by digest (ZIGBUILD_IMAGE for
# Linux and macOS, XWIN_IMAGE for Windows), with the checkout mounted at RELEASE_ROOT, the path
# GitLab builds in, as the working directory. release-job.sh sets every variable that changes the
# build's bytes; this script passes none. The container writes as root, so the runner's user is
# given dist/release afterwards. Prints the image, the wall time and the disk use before and after,
# also to $GITHUB_STEP_SUMMARY when that is set: nobody has timed a clean build on a hosted runner.
# Usage: github-build.sh <linux-x64|linux-arm64|macos|windows-x64|windows-arm64> [<tag>]
set -eu
ci="$(dirname "$0")"
. "$ci/release-env.sh"
platform="${1:?Name the platform: linux-x64, linux-arm64, macos, windows-x64 or windows-arm64.}"
tag="${2:-}"
workspace="${GITHUB_WORKSPACE:-$(pwd)}"

fail() {
    echo "github-build: $*" >&2
    exit 1
}

# The value of one variable of ci/checks.yml, quotes removed; exactly one line must name it.
checks_variable() {
    value="$(sed -n "s/^ *$1: *//p" "$ci/checks.yml")"
    [ -n "$value" ] && [ "$(printf '%s\n' "$value" | wc -l)" -eq 1 ] ||
        fail "ci/checks.yml must name $1 exactly once"
    value="${value#\"}"
    printf '%s\n' "${value%\"}"
}

case " $RELEASE_PLATFORMS " in *" $platform "*) ;; *) fail "unknown platform: $platform" ;; esac
case "$platform" in
    windows-*)
        xwin_version="$(checks_variable XWIN_IMAGE_VERSION)"
        image="$(checks_variable XWIN_IMAGE | sed "s/\\\$XWIN_IMAGE_VERSION/$xwin_version/")"
        ;;
    *) image="$(checks_variable ZIGBUILD_IMAGE)" ;;
esac
printf '%s\n' "$image" | grep -Eqx '[a-z0-9./_-]+:[A-Za-z0-9._-]+@sha256:[0-9a-f]{64}' ||
    fail "the image of $platform is not pinned by digest: $image"

report() {
    printf '%s\n' "$@"
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
        printf '%s\n' "$@" >> "$GITHUB_STEP_SUMMARY"
    fi
}

# The root file system holds the checkout and Docker's images; a hosted runner also has /mnt.
disk() {
    df -h / /mnt 2> /dev/null || true
}

started="$(date +%s)"
docker pull --quiet "$image"
pulled="$(date +%s)"
disk_before="$(disk)"
docker run --rm -v "$workspace:$RELEASE_ROOT" -w "$RELEASE_ROOT" "$image" \
    sh ci/release-job.sh "$platform" ${tag:+"$tag"}
built="$(date +%s)"
docker run --rm -v "$workspace:$RELEASE_ROOT" -w "$RELEASE_ROOT" "$image" \
    chown -R "$(id -u):$(id -g)" dist/release
disk_after="$(disk)"
sizes="$(cd "$workspace" && du -sh target .cargo-home .xwin-cache .build-deps dist 2> /dev/null || true)"

report "### Build of $platform${tag:+ for $tag}" "" \
    "- Image: \`$image\`" \
    "- Image pull: $((pulled - started)) s" \
    "- Build and package, clean: $((built - pulled)) s" "" \
    "Disk before the build and after it, then the build's folders:" "" '```' \
    "$disk_before" "$disk_after" "" "$sizes" '```'
