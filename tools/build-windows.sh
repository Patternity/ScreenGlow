#!/usr/bin/env bash
# Build the native x64 Windows release using a user-installed cross toolchain.
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
llvm_root="${SCREENGLOW_LLVM_ROOT:-${XDG_DATA_HOME:-$HOME/.local/share}/screenglow-cross}"
if [[ -x "$llvm_root/bin/clang" && -x "$llvm_root/bin/lld-link" ]]; then
    export PATH="$llvm_root/bin:$PATH"
    if [[ -d "$llvm_root/usr/lib/x86_64-linux-gnu" ]]; then
        export LD_LIBRARY_PATH="$llvm_root/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
    fi
fi
for tool in cargo rustup clang lld-link cargo-xwin; do
    command -v "$tool" >/dev/null || {
        printf 'Missing %s. See WINDOWS_HANDOFF.md for cross-build setup.\n' "$tool" >&2
        exit 1
    }
done
target=x86_64-pc-windows-msvc
if ! rustup target list --installed | grep -Fxq "$target"; then
    printf 'Missing Rust target. Run rustup target add %s.\n' "$target" >&2
    exit 1
fi

# cargo-xwin retains the SDK/CRT in the user cache. See the upstream license notice
# in WINDOWS_HANDOFF.md before using this script on a fresh machine.
cargo xwin build --locked --release --target "$target" "$@"
