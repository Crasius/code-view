#!/bin/sh
# Cross-builds the release binary of one platform on the Linux runner into dist/<platform>/, the
# folder ci/publish-creative-downloads.sh publishes. docs/release.md says why each platform is built
# this way. Needs the image of its job (.gitlab-ci.yml) and ci/install-build-deps.sh.
# Usage: build-release.sh <linux-x64|linux-arm64|macos|windows-x64|windows-arm64> [<tag>]
# A tag vX.Y.Z must match the version of Cargo.toml.
set -eu
platform="${1:?Name the platform: linux-x64, linux-arm64, macos, windows-x64 or windows-arm64.}"
tag="${2:-}"
target_dir="${CARGO_TARGET_DIR:-target}"

rustup show active-toolchain || rustup toolchain install

version="$(cargo pkgid -p review-app | sed 's/.*[#@]//')"
if [ -n "$tag" ] && [ "$tag" != "v$version" ]; then
    echo "The tag $tag does not match the version $version in Cargo.toml." >&2
    exit 1
fi

# The oldest glibc the Linux builds run on: Debian 11 and Ubuntu 20.04.
glibc=2.31

# Writes the license notices of what links on the given targets (docs/release.md, Third-party notices).
# Usage: write_notices <file> --target <triple> [--target <triple>]
write_notices() {
    notices="$1"
    shift
    sh ci/notices.sh "$notices" "$@"
    {
        printf '\n================================================================================\n'
        printf 'The Phosphor icon fonts, built into the program\n\n'
        cat crates/cv-base/assets/Phosphor-LICENSE-MIT.txt
        printf '\n================================================================================\n'
        printf 'The C# syntax grammar, built into the program\n\n'
        cat crates/review-grammars/grammars/csharp-license.txt
        printf '\n================================================================================\n'
        printf 'The syntax grammars of the bat project, built into the program through two-face\n'
        printf '(https://github.com/sharkdp/bat, https://codeberg.org/CosmicHarper/two-face)\n\n'
        env -u RUSTFLAGS cargo run --quiet --locked -p review-grammars --example grammar_notices
    } >> "$notices"
}

# The Windows SDK and CRT that cargo-xwin downloads, pinned to what the image's cargo-xwin resolved
# from the Visual Studio 17 manifest on 2026-11-30, so that a warm cache and a fresh download link the
# same libraries. cargo-xwin takes a cache whose architectures fit as complete, whatever versions it
# holds, so a cache with another pin is dropped first.
xwin_pin() {
    export XWIN_VERSION=17 XWIN_SDK_VERSION=10.0.26100 XWIN_CRT_VERSION=14.44.17.14
    cache="${XWIN_CACHE_DIR:?Name the folder of cargo-xwin's download.}"
    pin="$XWIN_VERSION $XWIN_SDK_VERSION $XWIN_CRT_VERSION"
    if [ "$(cat "$cache/xwin-pin" 2> /dev/null || true)" != "$pin" ]; then
        echo "The xwin cache holds no download of $pin; it downloads again."
        rm -rf "$cache/xwin"
        mkdir -p "$cache"
        printf '%s\n' "$pin" > "$cache/xwin-pin"
    fi
}

# A static C runtime: a fresh Windows need not have the Visual C++ redistributable. Its libraries name
# debug files that only Microsoft has (LNK4099), and the release build strips debug info. /Brepro has
# lld-link take the timestamp from a hash of the content instead of the clock. /DEBUG:NONE drops the
# PDB nobody ships: its GUID hashes rustc's random temporary link folder, and the program embeds that
# GUID, so with a PDB two links of the same input differ. The flags go through the target's variable:
# cargo-xwin sets that one, and RUSTFLAGS would replace it.
build_windows() {
    rustup target add "$1"
    xwin_pin
    export "CARGO_TARGET_$(echo "$1" | tr 'a-z-' 'A-Z_')_RUSTFLAGS=-C target-feature=+crt-static -C link-arg=/IGNORE:4099 -C link-arg=/Brepro -C link-arg=/DEBUG:NONE"
    cargo xwin build --locked --release -p review-app --bin CodeView --target "$1"
    cp "$target_dir/$1/release/CodeView.exe" "$output/CodeView.exe"
    write_notices "$output/THIRD-PARTY-NOTICES.txt" --target "$1"
}

build_linux() {
    rustup target add "$1"
    cargo zigbuild --locked --release -p review-app --bin CodeView --target "$1.$glibc"
    cp "$target_dir/$1/release/CodeView" "$output/CodeView"
    write_notices "$output/THIRD-PARTY-NOTICES.txt" --target "$1"
}

output="dist/$platform"
rm -rf "$output"
mkdir -p "$output"

case "$platform" in
    linux-x64) build_linux x86_64-unknown-linux-gnu ;;
    linux-arm64) build_linux aarch64-unknown-linux-gnu ;;
    macos)
        # Creative Downloads takes one macOS depot without an architecture, so one universal binary
        # serves Apple silicon and Intel. The image brings the SDK (SDKROOT).
        MACOSX_DEPLOYMENT_TARGET="$(sh scripts/bundle-macos.sh --deployment-target)"
        export MACOSX_DEPLOYMENT_TARGET
        rustup target add aarch64-apple-darwin x86_64-apple-darwin
        cargo zigbuild --locked --release -p review-app --bin CodeView --target universal2-apple-darwin
        sh scripts/bundle-macos.sh "$output" "$target_dir/universal2-apple-darwin/release/CodeView" "$version"
        write_notices "$output/Code View.app/Contents/Resources/THIRD-PARTY-NOTICES.txt" \
            --target aarch64-apple-darwin --target x86_64-apple-darwin
        ;;
    windows-x64) build_windows x86_64-pc-windows-msvc ;;
    windows-arm64) build_windows aarch64-pc-windows-msvc ;;
    *)
        echo "Unknown platform: $platform" >&2
        exit 2
        ;;
esac

find "$output" -type f -exec ls -l {} +
