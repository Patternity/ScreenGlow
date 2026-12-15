#!/usr/bin/env python3
"""Packs the supplied PNG renditions into a macOS icon file, without changing the artwork.

Usage: tools/macos-icon.py OUTPUT.icns

The container is simple: a header, then each PNG with a four-letter type that states its size and
scale. Works on every system, so the bundle does not depend on iconutil.
"""

import os
import struct
import sys

ICONS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets", "icons")
# Type, pixels of the rendition: the points and scale follow from the type.
TYPES = (
    ("ic11", 32),  # 16 points at 2x
    ("ic12", 64),  # 32 points at 2x
    ("ic07", 128),
    ("ic13", 256),  # 128 points at 2x
    ("ic08", 256),
    ("ic14", 512),  # 256 points at 2x
    ("ic09", 512),
)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    entries = b""
    for kind, size in TYPES:
        with open(os.path.join(ICONS, f"screenglow-{size}.png"), "rb") as handle:
            png = handle.read()
        if png[:8] != b"\x89PNG\r\n\x1a\n" or struct.unpack(">II", png[16:24]) != (size, size):
            sys.exit(f"screenglow-{size}.png is not a {size}x{size} PNG")
        entries += kind.encode() + struct.pack(">I", len(png) + 8) + png
    with open(sys.argv[1], "wb") as handle:
        handle.write(b"icns" + struct.pack(">I", len(entries) + 8) + entries)


if __name__ == "__main__":
    main()
