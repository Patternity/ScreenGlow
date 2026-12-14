#!/usr/bin/env bash
# Builds and packages a ScreenGlow release: versioned ZIP archives for Linux and Windows
# x86_64, a release manifest (commit, SGLP revision, toolchain, configuration format,
# per-file SHA-256), an optional Ed25519 signature and SHA256SUMS.
#
# Usage: tools/package-release.sh VERSION NOTES_FILE [options]
#   --output DIR              where the release files go (default target/release-artifacts/VERSION)
#   --prebuilt-linux DIR      package these Linux executables instead of building them
#   --prebuilt-windows DIR    package these Windows executables instead of building them
#   --skip-windows            package Linux only (local development)
#   --prerelease              mark the manifest as a prerelease
#   --allow-dirty             package a working tree with uncommitted changes (never for releases)
#
# Signing: official releases are signed offline afterwards (RELEASE_PROCESS.md). For a local
# test, set SCREENGLOW_RELEASE_KEY_FILE to a file holding a hex PKCS#8 TEST key; it is read by
# screenglow-release only and never printed or copied. Without it the manifest is unsigned.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
[[ $# -ge 2 ]] || { sed -n '2,16p' "$0" >&2; exit 2; }
version=$1
notes=$2
shift 2
output="target/release-artifacts/$version"
prebuilt_linux=""
prebuilt_windows=""
skip_windows=0
prerelease=()
allow_dirty=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --output) output=$2; shift 2 ;;
        --prebuilt-linux) prebuilt_linux=$2; shift 2 ;;
        --prebuilt-windows) prebuilt_windows=$2; shift 2 ;;
        --skip-windows) skip_windows=1; shift ;;
        --prerelease) prerelease=(--prerelease); shift ;;
        --allow-dirty) allow_dirty=1; shift ;;
        *) printf 'unknown option %s\n' "$1" >&2; exit 2 ;;
    esac
done

crate_version=$(cargo metadata --locked --offline --no-deps --format-version 1 |
    python3 -I -c 'import json,sys; print(next(p["version"] for p in json.load(sys.stdin)["packages"] if p["name"] == "screenglow-app"))')
if [[ "$version" != "$crate_version" ]]; then
    printf 'VERSION %s differs from the workspace version %s\n' "$version" "$crate_version" >&2
    exit 1
fi
if [[ $allow_dirty -eq 0 ]] && ! git diff --quiet HEAD --; then
    printf 'the working tree has uncommitted changes (use --allow-dirty for a local test)\n' >&2
    exit 1
fi
[[ -f "$notes" ]] || { printf 'notes file %s not found\n' "$notes" >&2; exit 1; }

commit=$(git rev-parse HEAD)
sglp_revision=$(grep -m1 -o 'sglp.git", rev = "[0-9a-f]*"' Cargo.toml | grep -o '[0-9a-f]\{40\}')
toolchain=$(rustc --version)
cargo_version=$(cargo --version)
config_format=$(grep -o 'pub const FORMAT_VERSION: u64 = [0-9]*' crates/screenglow-core/src/config.rs | grep -o '[0-9]*$')
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export SOURCE_DATE_EPOCH
built=$(date -u -d "@$SOURCE_DATE_EPOCH" +%Y-%m-%dT%H:%M:%SZ)

release_tool() {
    cargo run --locked --release --quiet -p screenglow-update --features release-tool --bin screenglow-release -- "$@"
}

if [[ -z "$prebuilt_linux" ]]; then
    cargo build --locked --release -p screenglow-app
    prebuilt_linux=target/release
fi
if [[ $skip_windows -eq 0 && -z "$prebuilt_windows" ]]; then
    tools/build-windows.sh -p screenglow-app
    prebuilt_windows=target/x86_64-pc-windows-msvc/release
fi

rm -rf "$output"
mkdir -p "$output/stage"

stage() {
    local os=$1 target=$2 source=$3 suffix=$4
    local directory="$output/stage/$os-x86_64"
    mkdir -p "$directory"
    cp "$source/screenglow$suffix" "$source/screenglow-cli$suffix" "$directory/"
    sed "s/@VERSION@/$version/" "tools/dist/README-$os.txt" > "$directory/README.txt"
    cp LICENSE "$directory/LICENSE.txt"
    python3 -I tools/third-party-notices.py "$target" "$directory/THIRD_PARTY_NOTICES.txt"
    cat > "$directory/BUILD_INFO.txt" <<EOF
ScreenGlow $version
Source commit: $commit
SGLP dependency revision: $sglp_revision
Target: $target
Toolchain: $toolchain; $cargo_version
Configuration format: $config_format
Source date: $built
EOF
    release_tool package --version "$version" --os "$os" --arch x86_64 --target "$target" \
        --input "$directory" --output "$output" \
        "screenglow$suffix" "screenglow-cli$suffix" README.txt LICENSE.txt THIRD_PARTY_NOTICES.txt BUILD_INFO.txt
}

stage linux x86_64-unknown-linux-gnu "$prebuilt_linux" ""
if [[ $skip_windows -eq 0 ]]; then
    stage windows x86_64-pc-windows-msvc "$prebuilt_windows" ".exe"
fi

manifest="$output/ScreenGlow-$version-manifest.json"
release_tool manifest --version "$version" --commit "$commit" --sglp-revision "$sglp_revision" \
    --toolchain "$toolchain" --config-format "$config_format" --notes "$notes" "${prerelease[@]}" \
    --output "$manifest" "$output"/*.artifact.json
cp "$notes" "$output/RELEASE_NOTES.md"

if [[ -n "${SCREENGLOW_RELEASE_KEY_FILE:-}" ]]; then
    release_tool sign --private-key "$SCREENGLOW_RELEASE_KEY_FILE" --manifest "$manifest"
    public_key=$(release_tool public-key --private-key "$SCREENGLOW_RELEASE_KEY_FILE" | sed -n 's/^public key: //p')
    release_tool verify --public-key "$public_key" --manifest "$manifest" --artifacts "$output"
    if ! grep -q "$public_key" crates/screenglow-update/release-trust.json; then
        printf 'warning: the signing key is not in release-trust.json; applications will reject this release\n' >&2
    fi
else
    printf 'warning: SCREENGLOW_RELEASE_KEY_FILE is not set; the manifest is unsigned\n' >&2
fi

rm -rf "$output/stage" "$output"/*.artifact.json
(cd "$output" && shopt -s nullglob && sha256sum -- *.zip *.json *.sig > SHA256SUMS)
printf '\nRelease files in %s:\n' "$output"
ls -l "$output"
