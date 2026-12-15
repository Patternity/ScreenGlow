#!/usr/bin/env bash
# Checks or builds ScreenGlow for Apple silicon on Linux, without an Apple SDK.
#
# Usage: ZIG=/path/to/zig tools/macos-from-linux.sh check|build
#   check   Clippy for the whole workspace with warnings as errors
#   build   the two executables in target/aarch64-apple-darwin/release
#
# Zig (tested with 0.17.1) compiles the C dependencies with the open Darwin headers it ships and
# links. The system frameworks are represented by stubs that contain nothing but their install names,
# so all their symbols are looked up when the program starts. A misspelled or missing symbol is
# therefore found only on a Mac. Use such a build for tests; build releases with
# tools/package-macos.sh on a Mac.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
mode=${1:-}
[[ "$mode" == check || "$mode" == build ]] || { sed -n '2,14p' "$0" >&2; exit 2; }
zig=$(command -v "${ZIG:-zig}") || { printf 'set ZIG to the zig executable\n' >&2; exit 1; }
target=aarch64-apple-darwin
cross=$PWD/target/macos-cross
rm -rf "$cross/bin" "$cross/stubs"
mkdir -p "$cross/bin" "$cross/stubs" "$cross/empty-sdk"

# Zig takes the target and the system version in its own form.
for tool in cc c++; do
    cat > "$cross/bin/$tool" <<WRAPPER
#!/usr/bin/env bash
arguments=()
skip=0
for argument in "\$@"; do
    if [[ \$skip == 1 ]]; then skip=0; continue; fi
    case "\$argument" in
        --target=* | -mmacosx-version-min=* | -mmacos-version-min=*) ;;
        -arch | -isysroot | -target) skip=1 ;;
        *) arguments+=("\$argument") ;;
    esac
done
exec "$zig" $tool -target aarch64-macos.14.0-none "\${arguments[@]}"
WRAPPER
done
printf '#!/usr/bin/env bash\nexec "%s" ar "$@"\n' "$zig" > "$cross/bin/ar"
# Not just "link": from that name Cargo's compiler concludes that it runs a bare linker.
printf '#!/usr/bin/env bash\nexec "%s/bin/cc" "$@" -F"%s/stubs" -L"%s/stubs" -Wl,-undefined,dynamic_lookup\n' \
    "$cross" "$cross" "$cross" > "$cross/bin/ziglink"
chmod +x "$cross/bin/"*

stub() { # FILE INSTALL_NAME
    printf -- "--- !tapi-tbd\ntbd-version: 4\ntargets: [ arm64-macos ]\ninstall-name: '%s'\ncurrent-version: 1\ncompatibility-version: 1\n...\n" \
        "$2" > "$1"
}
for framework in AppKit ApplicationServices AVFoundation Carbon ColorSync CoreAudio CoreAudioTypes \
    CoreBluetooth CoreFoundation CoreGraphics CoreMedia CoreServices CoreText CoreVideo Foundation IOKit \
    IOSurface Metal OpenGL QuartzCore ScreenCaptureKit Security SystemConfiguration UniformTypeIdentifiers; do
    revision=A
    [[ $framework == AppKit || $framework == Foundation ]] && revision=C
    mkdir -p "$cross/stubs/$framework.framework"
    stub "$cross/stubs/$framework.framework/$framework.tbd" \
        "/System/Library/Frameworks/$framework.framework/Versions/$revision/$framework"
done
stub "$cross/stubs/libobjc.tbd" /usr/lib/libobjc.A.dylib
stub "$cross/stubs/libiconv.tbd" /usr/lib/libiconv.2.dylib

export SDKROOT=$cross/empty-sdk MACOSX_DEPLOYMENT_TARGET=14.0
export CC_aarch64_apple_darwin=$cross/bin/cc CXX_aarch64_apple_darwin=$cross/bin/c++
export AR_aarch64_apple_darwin=$cross/bin/ar CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=$cross/bin/ziglink
export ZIG_GLOBAL_CACHE_DIR=$cross/cache ZIG_LOCAL_CACHE_DIR=$cross/cache
if [[ "$mode" == check ]]; then
    cargo clippy --locked --target "$target" --workspace --all-targets -- -D warnings
else
    cargo build --locked --release --target "$target" -p screenglow-app
fi
