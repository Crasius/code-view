#!/bin/sh
# The one build entry point of a release on both forges: GitLab's build jobs (.gitlab-ci.yml) and
# GitHub's release workflow run it in the image ci/checks.yml pins, with the checkout at
# RELEASE_ROOT (ci/release-env.sh) as the working directory and nothing else set. It sets every
# variable that can change the build's bytes itself, then installs the build tools, builds the
# platform into dist/<platform>/ (ci/build-release.sh) and packs dist/release/ (ci/package-release.sh).
# Usage: release-job.sh <linux-x64|linux-arm64|macos|windows-x64|windows-arm64> [<tag>]
# With a tag vX.Y.Z the checkout must be at RELEASE_ROOT, since every embedded path starts there.
set -eu
platform="${1:?Name the platform: linux-x64, linux-arm64, macos, windows-x64 or windows-arm64.}"
tag="${2:-}"

if [ ! -f ci/release-env.sh ]; then
    echo "Run release-job.sh from the root of the checkout." >&2
    exit 2
fi
. ci/release-env.sh
release_label "$platform" > /dev/null

if [ "$PWD" != "$RELEASE_ROOT" ]; then
    if [ -n "$tag" ]; then
        echo "The release $tag must build with the checkout at $RELEASE_ROOT, not at $PWD:" >&2
        echo "every embedded build path starts there. Mount or clone it there and run from that folder." >&2
        exit 1
    fi
    echo "Building at $PWD, not $RELEASE_ROOT: the bytes will differ from a release build." >&2
fi

# own <name> <value>: sets a variable the build's bytes depend on. ci/checks.yml sets the same values
# for GitLab's lint and test, whose caches these builds share; a value the caller gives that
# disagrees is drift between the two files and stops the build instead of changing its bytes.
own() {
    given="$(printenv "$1" || true)"
    if [ -n "$given" ] && [ "$given" != "$2" ]; then
        echo "The environment sets $1=$given, but a release build needs $1=$2 (ci/release-job.sh)." >&2
        echo "Make ci/checks.yml and ci/release-job.sh agree, or unset it." >&2
        exit 1
    fi
    export "$1=$2"
}

# Both pinned images set CARGO_HOME to rustup's home, where the cargo plugins stay; the downloaded
# crates move below the checkout, as ci/checks.yml says.
if [ "${CARGO_HOME:-}" = /usr/local/cargo ]; then
    unset CARGO_HOME
fi
own CARGO_HOME "$PWD/.cargo-home"
own BUILD_DEPS "$PWD/.build-deps"
own XWIN_CACHE_DIR "$PWD/.xwin-cache"
own CARGO_INCREMENTAL 0
own CARGO_PROFILE_DEV_DEBUG 0
own CARGO_PROFILE_TEST_DEBUG 0

# What else changes the bytes and neither pipeline sets: refused rather than unset, so that a
# caller learns that its setting had no effect.
for name in RUSTFLAGS CARGO_ENCODED_RUSTFLAGS CARGO_BUILD_RUSTFLAGS RUSTC RUSTC_WRAPPER \
    RUSTC_WORKSPACE_WRAPPER CARGO_BUILD_RUSTC CARGO_BUILD_RUSTC_WRAPPER CARGO_TARGET_DIR \
    CARGO_BUILD_TARGET_DIR SOURCE_DATE_EPOCH MACOSX_DEPLOYMENT_TARGET XWIN_VERSION \
    XWIN_SDK_VERSION XWIN_CRT_VERSION XWIN_CROSS_COMPILER; do
    if [ -n "$(printenv "$name" || true)" ]; then
        echo "The environment sets $name, which a release build sets itself or leaves unset; unset it." >&2
        exit 1
    fi
done
for name in $(env | sed -n 's/^\(CARGO_PROFILE_RELEASE_[A-Z0-9_]*\)=.*/\1/p; s/^\(CARGO_TARGET_[A-Z0-9_]*\)=.*/\1/p'); do
    echo "The environment sets $name, which changes a release build; unset it." >&2
    exit 1
done

export PATH="$BUILD_DEPS/usr/bin:$PATH"
sh ci/install-build-deps.sh cargo-about
sh ci/build-release.sh "$platform" "$tag"
sh ci/package-release.sh "$platform"
