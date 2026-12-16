#!/bin/sh
# Cross-builds the release binary of one platform on the Linux runner into dist/<platform>/, the
# folder ci/package-release.sh packs into the release archive. docs/release.md says why each
# platform is built this way. ci/release-job.sh runs it in the image ci/checks.yml pins, with
# ci/install-build-deps.sh.
# Usage: build-release.sh <linux-x64|linux-arm64|macos|windows-x64|windows-arm64> [<tag>]
# A tag vX.Y.Z must match the version of Cargo.toml, and CHANGELOG.md must have that version's section.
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
# Every release carries its CHANGELOG.md section as notes; a build without one stops before a tag.
sh ci/release-notes.sh "v$version" > /dev/null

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

# The Windows SDK and CRT that cargo-xwin downloads, so that a warm cache on GitLab and a fresh
# download on GitHub link the same files. The ids are what the image's cargo-xwin resolved from the
# Visual Studio 17 manifest on 2026-11-30; they pick the packages, but that channel moves, and
# Microsoft can service a package under the same id. So the pin is also the SHA-256 of the unpacked
# headers and libraries (xwin_content), taken from that download: other content stops the build.
# cargo-xwin takes a cache whose architectures fit as complete, whatever it holds, so a cache with
# other ids is dropped first, and a cache with other content is downloaded once more before the
# build stops.
xwin_pin() {
    export XWIN_VERSION=17 XWIN_SDK_VERSION=10.0.26100 XWIN_CRT_VERSION=14.44.17.14
    content=bb67668e58d68553fd5223c40255ff4386a5de670ffd2517603d808d97ebfea2
    cache="${XWIN_CACHE_DIR:?Name the folder of cargo-xwin's download.}"
    pin="$XWIN_VERSION $XWIN_SDK_VERSION $XWIN_CRT_VERSION"
    if [ "$(cat "$cache/xwin-pin" 2> /dev/null || true)" != "$pin" ]; then
        echo "The xwin cache holds no download of $pin; it downloads again."
        rm -rf "$cache/xwin"
        mkdir -p "$cache"
        printf '%s\n' "$pin" > "$cache/xwin-pin"
    fi
    cargo xwin cache xwin
    if [ "$(xwin_content "$cache/xwin")" != "$content" ]; then
        echo "The xwin cache holds other files than the pinned download; it downloads again."
        rm -rf "$cache/xwin"
        cargo xwin cache xwin
    fi
    found="$(xwin_content "$cache/xwin")"
    if [ "$found" != "$content" ]; then
        echo "A fresh download of the Windows SDK and CRT $pin hashes to $found, not to the pinned" >&2
        echo "$content: Microsoft changed the packages. Check what changed, then pin the new hash in" >&2
        echo "xwin_pin (ci/build-release.sh); the next release then differs from the last one." >&2
        exit 1
    fi
}

# Prints one SHA-256 over the names and contents of the regular files below crt/ and sdk/ of an
# xwin download; the symbolic links xwin adds for other spellings point into the same files.
# Usage: xwin_content <folder>
xwin_content() {
    (cd "$1" && find crt sdk -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum | cut -c1-64)
}

# A static C runtime: a fresh Windows need not have the Visual C++ redistributable. Its libraries name
# debug files that only Microsoft has (LNK4099), and the release build strips debug info. /Brepro has
# lld-link take the timestamp from a hash of the content instead of the clock. /DEBUG:NONE drops the
# PDB nobody ships: with a PDB, two links of the same input differed in the PDB's content-hash GUID,
# which the program embeds (which input varies is not identified). The flags go through the target's variable:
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
