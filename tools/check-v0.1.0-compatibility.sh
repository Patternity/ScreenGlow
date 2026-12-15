#!/usr/bin/env bash
# Checks the configuration fixtures against the real code of the v0.1.0 release.
#
# Usage: tools/check-v0.1.0-compatibility.sh [--update] [V0.1.0-SCREENGLOW-CLI]
#   --update   replace the legacy fixtures with what v0.1.0 writes (only if the room in
#              tools/v0.1.0-compatibility/main.rs was changed on purpose)
#
# Exports the source of the v0.1.0 tag, builds a small program against its configuration
# code and verifies that
#   1. the legacy fixtures are byte for byte what v0.1.0 writes;
#   2. v0.1.0 loads a room with lights of newer drivers, leaves those lights alone and saves
#      the same bytes again.
# With the released screenglow-cli as argument, both rooms also pass through that program, in
# an isolated profile, without Bluetooth and with the lighting stopped.
set -euo pipefail
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
fixtures=$PWD/crates/screenglow-core/tests/fixtures/v0.1.0
update=0
if [[ ${1:-} == --update ]]; then update=1; shift; fi
released=${1:-}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

git archive v0.1.0 Cargo.toml Cargo.lock .cargo crates | tar -x --one-top-level="$work/v0.1.0"
mkdir -p "$work/check/src"
cp tools/v0.1.0-compatibility/main.rs "$work/check/src/main.rs"
cp "$work/v0.1.0/Cargo.lock" "$work/check/Cargo.lock"
cat > "$work/check/Cargo.toml" <<TOML
[package]
name = "v0-1-0-compatibility"
version = "0.0.0"
edition = "2024"
publish = false
[dependencies]
screenglow-core = { path = "../v0.1.0/crates/screenglow-core" }
[workspace]
TOML
(cd "$work/check" && cargo build --quiet)
program="$work/check/target/debug/v0-1-0-compatibility"

"$program" write "$work/legacy"
if [[ $update == 1 ]]; then
    cp "$work/legacy/config.json" "$fixtures/config.json"
    cp "$work/legacy/state.json" "$fixtures/state.json"
fi
cmp "$work/legacy/config.json" "$fixtures/config.json"
cmp "$work/legacy/state.json" "$fixtures/state.json"
echo "ok: the legacy fixtures are what v0.1.0 writes"

newer=$fixtures/newer-drivers
"$program" resave "$newer" "$work/resaved" | tee "$work/devices"
cmp "$work/resaved/config.json" "$newer/config.json"
cmp "$work/resaved/state.json" "$newer/state.json"
if grep -E '/(ble|sim|udp):.* operated' "$work/devices"; then
    echo "v0.1.0 would operate a light of another driver" >&2
    exit 1
fi
grep -q '^ble:.* operated' "$work/devices"
echo "ok: v0.1.0 keeps lights of newer drivers and does not operate them"

if [[ -n "$released" ]]; then
    for room in "$fixtures" "$newer"; do
        profile="$work/profile"
        rm -rf "$profile"
        mkdir -p "$profile/screenglow"
        cp "$room/config.json" "$profile/screenglow/config.json"
        "$released" --headless --no-bluetooth --seconds 1 --save --config-root "$profile" 2>/dev/null
        cmp "$profile/screenglow/config.json" "$room/config.json"
    done
    echo "ok: the released program saves both rooms unchanged"
fi
