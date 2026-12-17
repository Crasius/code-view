#!/bin/sh
# The one home of the release's fixed names, sourced by the release scripts of both forges: the
# GitHub repository and workflow that build and attest a release, the root path every release build
# runs at, and the platforms. Sourcing it sets variables and defines functions only.
# Usage: . ci/release-env.sh
#   release_label <platform>              linux-x64, linux-arm64, macos-universal, windows-x64 or
#                                         windows-arm64; an unknown platform fails
#   release_archive <version> <platform>  CodeView-<version>-<label>.zip

RELEASE_REPOSITORY=Crasius/code-view
RELEASE_WORKFLOW=.github/workflows/release.yml
# Every embedded build path starts here (GitLab's default clone path), so a build elsewhere has other
# bytes: ci/release-job.sh refuses a tag at another path. GitHub's release builds mount the checkout
# here, so GitLab's manual reproducibility audit can compare its bytes with the release's.
RELEASE_ROOT=/builds/northbyte/code-view/app

RELEASE_PLATFORMS="linux-x64 linux-arm64 macos windows-x64 windows-arm64"

release_label() {
    case "${1:-}" in
        linux-x64 | linux-arm64 | windows-x64 | windows-arm64) printf '%s\n' "$1" ;;
        macos) printf '%s\n' macos-universal ;;
        *)
            echo "Unknown platform '${1:-}': name one of $RELEASE_PLATFORMS." >&2
            return 2
            ;;
    esac
}

release_archive() {
    if [ -z "${1:-}" ]; then
        echo "Name the version, such as 0.1.8, and the platform." >&2
        return 2
    fi
    release_archive_label="$(release_label "${2:-}")" || return 2
    printf 'CodeView-%s-%s.zip\n' "$1" "$release_archive_label"
}
