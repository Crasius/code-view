#!/bin/sh
# Packs one platform's release build, dist/<platform>/ as ci/build-release.sh writes it, into
# dist/release/<archive> (ci/release-env.sh names it) and writes the platform's checksum fragment
# dist/release/<platform>.sha256. The archive is byte-identical for identical input files: entries
# sorted bytewise, the fixed time 1980-01-01 00:00:00, mode 755 for the program and 644 for every
# other file, no extra fields, no comment, deflate at level 9. The fragment is sha256sum text: the
# archive under its file name, then every file inside it as <platform>/<path below dist/<platform>/>,
# sorted bytewise. ci/release-job.sh runs it in the build's image, whose python3 writes the archive.
# Usage: package-release.sh <linux-x64|linux-arm64|macos|windows-x64|windows-arm64>
set -eu
platform="${1:?Name the platform: linux-x64, linux-arm64, macos, windows-x64 or windows-arm64.}"
. ci/release-env.sh
release_label "$platform" > /dev/null

# The files a platform ships and, first, its program: anything missing or extra stops the packing.
case "$platform" in
    linux-*) files="CodeView
THIRD-PARTY-NOTICES.txt" ;;
    windows-*) files="CodeView.exe
THIRD-PARTY-NOTICES.txt" ;;
    macos) files="Code View.app/Contents/MacOS/CodeView
Code View.app/Contents/Info.plist
Code View.app/Contents/Resources/THIRD-PARTY-NOTICES.txt
Code View.app/Contents/Resources/codeview.icns" ;;
esac

version="$(cargo pkgid -p review-app | sed 's/.*[#@]//')"
archive="$(release_archive "$version" "$platform")"
mkdir -p dist/release
rm -f "dist/release/CodeView-"*"-$(release_label "$platform").zip" "dist/release/$platform.sha256"

# The program text comes on stdin, so the file list is an argument.
python3 -I - "dist/$platform" "$platform" "dist/release/$archive" "dist/release/$platform.sha256" \
    "$files" << 'EOF'
import hashlib, os, sys, zipfile

source, platform, archive, fragment, listed = sys.argv[1:6]
expected = [line for line in listed.split("\n") if line]
program = expected[0]
found = sorted(
    os.path.relpath(os.path.join(folder, name), source).replace(os.sep, "/")
    for folder, _, names in os.walk(source)
    for name in names
)
if sorted(expected) != found:
    sys.exit(f"package-release: dist/{platform}/ holds {found}, expected {sorted(expected)}")
names = sorted(expected, key=lambda name: name.encode())

partial = archive + ".partial"
lines = []
with zipfile.ZipFile(partial, "w") as packed:
    for name in names:
        with open(os.path.join(source, name), "rb") as file:
            data = file.read()
        entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
        entry.create_system = 3
        entry.external_attr = (0o100755 if name == program else 0o100644) << 16
        entry.compress_type = zipfile.ZIP_DEFLATED
        packed.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
        lines.append(f"{hashlib.sha256(data).hexdigest()}  {platform}/{name}\n")
os.replace(partial, archive)
with open(archive, "rb") as file:
    digest = hashlib.sha256(file.read()).hexdigest()
with open(fragment, "w", newline="\n") as out:
    out.write(f"{digest}  {os.path.basename(archive)}\n")
    out.writelines(lines)
EOF
cat "dist/release/$platform.sha256"
