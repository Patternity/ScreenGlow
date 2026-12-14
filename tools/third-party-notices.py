#!/usr/bin/env python3
"""Writes THIRD_PARTY_NOTICES.txt for one build target of ScreenGlow.

Usage: tools/third-party-notices.py TARGET_TRIPLE OUTPUT_FILE

Walks Cargo's resolved dependency graph from `screenglow-app` (normal and build
dependencies, no dev-dependencies) for the given target, and writes every package with
its SPDX license expression and the license files it ships. Identical texts are written
once with the list of packages that use them. Runs offline against the local registry.
"""

import hashlib
import json
import os
import subprocess
import sys
from collections import OrderedDict

ROOT_PACKAGE = "screenglow-app"
LICENSE_PREFIXES = ("license", "licence", "copying", "notice", "copyright", "unlicense")


def metadata(target):
    output = subprocess.run(
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
         "--filter-platform", target],
        check=True, capture_output=True, text=True,
    ).stdout
    return json.loads(output)


def runtime_packages(data):
    packages = {package["id"]: package for package in data["packages"]}
    workspace = set(data["workspace_members"])
    nodes = {node["id"]: node for node in data["resolve"]["nodes"]}
    root = next(pid for pid, package in packages.items() if package["name"] == ROOT_PACKAGE)
    seen, queue = set(), [root]
    while queue:
        current = queue.pop()
        if current in seen:
            continue
        seen.add(current)
        for dependency in nodes[current]["deps"]:
            kinds = {kind["kind"] for kind in dependency["dep_kinds"]}
            if kinds - {"dev"}:
                queue.append(dependency["pkg"])
    return sorted(
        (packages[pid] for pid in seen if pid not in workspace),
        key=lambda package: (package["name"], package["version"]),
    )


def license_files(package):
    directory = os.path.dirname(package["manifest_path"])
    # Git dependencies keep license files at the repository root.
    candidates = [directory, os.path.dirname(directory), os.path.dirname(os.path.dirname(directory))]
    for candidate in candidates:
        try:
            names = sorted(os.listdir(candidate))
        except OSError:
            continue
        found = [
            os.path.join(candidate, name)
            for name in names
            if name.lower().startswith(LICENSE_PREFIXES) and os.path.isfile(os.path.join(candidate, name))
        ]
        if found:
            return found
        if candidate != directory and os.path.exists(os.path.join(candidate, "Cargo.toml")):
            continue
    return []


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    target, output = sys.argv[1:]
    packages = runtime_packages(metadata(target))
    texts = OrderedDict()
    summary = []
    for package in packages:
        expression = package.get("license") or "see the license file"
        name = f"{package['name']} {package['version']}"
        summary.append(f"{name:<48} {expression}")
        files = license_files(package)
        if not files:
            texts.setdefault(("none", expression), []).append(name)
        for path in files:
            with open(path, encoding="utf-8", errors="replace") as handle:
                text = handle.read().strip()
            digest = hashlib.sha256(text.encode()).hexdigest()
            texts.setdefault((digest, text), []).append(f"{name} ({os.path.basename(path)})")
    with open(output, "w", encoding="utf-8") as handle:
        handle.write(f"Third-party software in ScreenGlow for {target}\n")
        handle.write("=" * 72 + "\n\n")
        handle.write("ScreenGlow includes the following Rust packages. Each is used under the\n")
        handle.write("license expression shown; where a package offers a choice, any of the\n")
        handle.write("listed licenses applies. The license texts the packages ship follow.\n\n")
        handle.write("\n".join(summary) + "\n\n")
        for (key, text), users in texts.items():
            handle.write("-" * 72 + "\n")
            handle.write("Used by: " + ", ".join(users) + "\n\n")
            if key == "none":
                handle.write(f"No license file is shipped; the SPDX expression is {text}.\n\n")
            else:
                handle.write(text + "\n\n")
    print(f"{len(packages)} packages, {len(texts)} distinct license texts -> {output}")


if __name__ == "__main__":
    main()
