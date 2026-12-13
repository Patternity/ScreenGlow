#!/usr/bin/env python3
"""Measure the production ScreenGlow/SGLP pipeline using isolated Linux profiles."""

import argparse
import json
import math
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def listener_belongs_to(pid, port):
    result = subprocess.run(
        ["ss", "-Hlnpt", "sport", "=", f":{port}"],
        check=True, capture_output=True, text=True,
    )
    return any(f"127.0.0.1:{port} " in line and f"pid={pid}," in line
               for line in result.stdout.splitlines())


def room(template, count, port):
    profile = json.loads(template.read_text())
    profile["game"]["port"] = port
    for index in range(len(profile["room"]["lights"]), count):
        azimuth = index * math.tau / count
        radius = 1.0 + index % 4 * 0.32
        name = f"Receiver {index + 1}"
        profile["room"]["lights"].append({
            "id": f"ring-{index}",
            "name": name,
            "x": 3 + radius * math.sin(azimuth),
            "y": 3 - radius * math.cos(azimuth),
            "z": 0.3 + index % 6 * 0.38,
            "shape": "Vertical Light Bar",
            "pixel_height": 0.8,
            "zone_count": 18,
            "device": {"transport": "sim", "value": f"SGLP-{index}"},
            "device_rate": 20,
        })
    return profile


def connect_credential(app, root, port, relative_token_file):
    deadline = time.monotonic() + 8
    token_file = root / relative_token_file
    while time.monotonic() < deadline:
        if app.poll() is not None:
            raise RuntimeError(f"ScreenGlow exited during startup ({app.returncode})")
        if token_file.is_file() and listener_belongs_to(app.pid, port):
            if token_file.is_symlink() or token_file.stat().st_mode & 0o077:
                raise RuntimeError("The test credential must be a private regular file")
            token = token_file.read_text().strip()
            if len(token) != 64 or any(char not in "0123456789abcdef" for char in token):
                raise RuntimeError("ScreenGlow did not produce a valid credential")
            return token
        time.sleep(0.05)
    raise RuntimeError("Timed out waiting for the launched ScreenGlow listener and credential")


def benchmark(options, width, rate, count, duration):
    name = f"{width}x{width // 2}-{rate}hz-{count}receivers-{duration}s"
    out = options.output / name
    out.mkdir()
    port = free_port()
    config = out / "room.json"
    config.write_text(json.dumps(room(options.profile, count, port), indent=2) + "\n")
    with tempfile.TemporaryDirectory(prefix="screenglow-sglp-") as directory:
        root = Path(directory)
        environment = {key: value for key, value in os.environ.items() if key != "SGLP_TOKEN"}
        with (out / "receiver.log").open("w") as log:
            app = subprocess.Popen(
                [str(options.receiver), "--config-root", str(root), "--import-config",
                 str(config), "--headless", "--no-bluetooth", "--start", "--metrics",
                 "--seconds", str(duration + 6)],
                env=environment, stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                token = connect_credential(app, root, port, options.token_file)
                with (out / "sender.log").open("w") as sender:
                    subprocess.run(
                        [str(options.sender), "sender", "--endpoint", f"127.0.0.1:{port}",
                         "--width", str(width), "--fps", str(rate), "--duration",
                         str(duration), "--pattern", "multiple"],
                        env={**environment, "SGLP_TOKEN": token}, stdout=sender,
                        stderr=subprocess.STDOUT, timeout=duration + 3, check=True,
                    )
                if app.wait(timeout=duration + 8) != 0:
                    raise RuntimeError(f"ScreenGlow exited with status {app.returncode}")
            finally:
                if app.poll() is None:
                    app.terminate()
                    app.wait(timeout=5)
    print(name, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--receiver", type=Path, required=True)
    parser.add_argument("--sender", type=Path, required=True)
    parser.add_argument("--token-file", type=Path, required=True, help="path relative to the test profile root")
    parser.add_argument("--profile", type=Path, default=Path("docs/sglp-demo/room.json"))
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--duration", type=int, default=8)
    parser.add_argument("--soak", type=int, default=40, help="seconds at 128×64 / 60 Hz")
    options = parser.parse_args()
    if options.token_file.is_absolute() or ".." in options.token_file.parts:
        parser.error("--token-file must be inside the test profile")
    options.receiver = options.receiver.resolve(strict=True)
    options.sender = options.sender.resolve(strict=True)
    options.output.mkdir(parents=True, exist_ok=True)
    for width in (16, 32, 64, 128):
        for rate in (30, 60):
            benchmark(options, width, rate, 50, options.duration)
    if options.soak:
        benchmark(options, 128, 60, 50, options.soak)


if __name__ == "__main__":
    main()
