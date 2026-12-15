#!/usr/bin/env bash
# Builds ScreenGlow.app for Apple silicon and packs it into a ZIP archive.
#
# Usage: tools/package-macos.sh OUTPUT_DIR [--prebuilt DIR]
#   --prebuilt DIR   package the executables in DIR instead of building them
#
# On a Mac this needs only the Xcode command line tools (xcode-select --install) and Rust with the
# target aarch64-apple-darwin. The bundle gets an ad-hoc signature, which is enough on the Mac that
# built it. macOS ties the granted permissions to the signature, so it may ask for Bluetooth and
# screen recording again after each build. Set SCREENGLOW_CODESIGN_IDENTITY to sign with a certificate.
#
# Elsewhere --prebuilt is required, and rcodesign (apple-codesign) must be in PATH or in RCODESIGN.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
[[ $# -ge 1 ]] || { sed -n '2,15p' "$0" >&2; exit 2; }
output=$1
shift
prebuilt=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --prebuilt) prebuilt=$2; shift 2 ;;
        *) printf 'unknown option %s\n' "$1" >&2; exit 2 ;;
    esac
done

target=aarch64-apple-darwin
minimum=14.0
version=$(python3 -c 'import re; print(re.search(r"^version = \"([^\"]+)\"", open("Cargo.toml").read(), re.M)[1])')
commit=$(git rev-parse HEAD)
[[ -z "$(git status --porcelain --untracked-files=no)" ]] || commit="$commit with uncommitted changes"

if [[ -z "$prebuilt" ]]; then
    [[ "$(uname -s)" == Darwin ]] || { printf 'building needs a Mac; use --prebuilt elsewhere\n' >&2; exit 1; }
    MACOSX_DEPLOYMENT_TARGET=$minimum cargo build --locked --release --target "$target" -p screenglow-app
    prebuilt=target/$target/release
fi

app="$output/ScreenGlow.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$prebuilt/screenglow" "$prebuilt/screenglow-cli" "$app/Contents/MacOS/"
chmod 755 "$app/Contents/MacOS/"*
python3 tools/macos-icon.py "$app/Contents/Resources/ScreenGlow.icns"
cp LICENSE "$app/Contents/Resources/LICENSE.txt"
python3 tools/third-party-notices.py "$target" "$app/Contents/Resources/THIRD_PARTY_NOTICES.txt"
cat > "$app/Contents/Resources/BUILD_INFO.txt" <<INFO
ScreenGlow $version
Source commit: $commit
Target: $target, macOS $minimum or later
Toolchain: $(rustc --version)
Built on: $(uname -sm)
INFO
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleExecutable</key>
    <string>screenglow</string>
    <key>CFBundleIconFile</key>
    <string>ScreenGlow</string>
    <key>CFBundleIdentifier</key>
    <string>org.patternity.screenglow</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>ScreenGlow</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$version</string>
    <key>CFBundleVersion</key>
    <string>$version</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.lifestyle</string>
    <key>LSMinimumSystemVersion</key>
    <string>$minimum</string>
    <key>NSBluetoothAlwaysUsageDescription</key>
    <string>ScreenGlow connects to your Bluetooth lights to show the colors of your screen.</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSHumanReadableCopyright</key>
    <string>Patternity. GNU General Public License version 3.</string>
</dict>
</plist>
PLIST

# The console program first: the signature of the bundle covers it.
if command -v codesign >/dev/null; then
    identity=${SCREENGLOW_CODESIGN_IDENTITY:--}
    codesign --force --sign "$identity" --identifier org.patternity.screenglow.cli "$app/Contents/MacOS/screenglow-cli"
    codesign --force --sign "$identity" --identifier org.patternity.screenglow "$app"
    codesign --verify --strict --verbose=2 "$app"
else
    "${RCODESIGN:-rcodesign}" sign "$app"
fi

sed "s/@VERSION@/$version/" tools/dist/README-macos.txt > "$output/README.txt"
archive="ScreenGlow-$version-macos-aarch64.zip"
rm -f "$output/$archive"
# Python keeps the executable bits on every system.
python3 - "$output" "$archive" <<'PACK'
import os, sys, zipfile
root, name = sys.argv[1:]
files = ["README.txt"]
for folder, directories, names in os.walk(os.path.join(root, "ScreenGlow.app")):
    directories.sort()
    files += [os.path.relpath(os.path.join(folder, name), root) for name in sorted(names)]
with zipfile.ZipFile(os.path.join(root, name), "w", zipfile.ZIP_DEFLATED) as archive:
    for path in files:
        full = os.path.join(root, path)
        info = zipfile.ZipInfo(path, (2026, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = (0o100000 | (os.stat(full).st_mode & 0o777)) << 16
        with open(full, "rb") as handle:
            archive.writestr(info, handle.read())
PACK
printf '%s\n' "$output/$archive"
