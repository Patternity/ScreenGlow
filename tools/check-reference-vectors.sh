#!/bin/sh
# Re-validates the golden vectors against the Python reference without modifying it.
# Usage: tools/check-reference-vectors.sh /path/to/python/ScreenGlow
set -eu
reference=${1:?usage: tools/check-reference-vectors.sh /path/to/python/ScreenGlow}
here=$(cd "$(dirname "$0")/.." && pwd)
export PYTHONDONTWRITEBYTECODE=1
"$reference/.venv/bin/python" "$reference/porting/generate.py" --check
expected=$(sha256sum "$reference/porting/vectors.json" | cut -d' ' -f1)
actual=$(sha256sum "$here/crates/screenglow-core/tests/fixtures/vectors.json" | cut -d' ' -f1)
if [ "$expected" != "$actual" ]; then
    echo "Rust fixture differs from the reference vectors" >&2
    exit 1
fi
echo "Rust fixture matches the reference ($actual)"
