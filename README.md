# ScreenGlow (Rust)

See [Windows handoff](docs/development/WINDOWS_HANDOFF.md) and [Windows port report](docs/development/WINDOWS_PORT_REPORT.md) for the MSVC build, Proton checks and pending native validation.

**Stage 2026-12-14 (updates):** **Settings → Software Updates** checks signed GitHub releases,
downloads and verifies them (Ed25519 manifest, per-file SHA-256) and installs them transactionally
with rollback through a small external updater. No official channel is configured yet, so this build
refuses updates (fail closed). See [UPDATE_SYSTEM_REPORT.md](docs/development/UPDATE_SYSTEM_REPORT.md),
[UPDATE_PROTOCOL.md](UPDATE_PROTOCOL.md) and [RELEASE_PROCESS.md](RELEASE_PROCESS.md).

**Stage 2026-12-14:** installer-free distribution. Per-user XDG and Known Folder storage
replaces `screenglow-rs` (copied once, never deleted), the SGLP token moves to a private
credential folder, and **Settings** gains **Startup & Behavior** (login autostart, start
minimized, lighting at startup) and **Storage**. One instance runs per profile, and lights you
switched off stay off after a restart. See [INSTALLATION_FREE_USAGE.md](INSTALLATION_FREE_USAGE.md)
and [STARTUP_AND_STORAGE_REPORT.md](docs/development/STARTUP_AND_STORAGE_REPORT.md).

**Stage 2026-12-13:** live **Color vibrance** (Selective Accents) and **Shadow depth**
controls (0 % keeps the previous colors exactly), a capture-size study (128×72 stays) and
minimize to the system tray. See [COLOR_ENHANCEMENT_REPORT.md](docs/development/COLOR_ENHANCEMENT_REPORT.md).

**Stage 2026-12-12:** the Physical Display projection (rows follow height, never plan
distance), a redesigned room editor with Light Mapping and a side view, Calibration Mode, a
new Glow Events editor with a Range Slider and Test Event, the system clipboard, a console-free
Windows GUI with a separate `screenglow-cli`, friendly display names and rotating logs. See
[SPATIAL_PROJECTION.md](docs/development/SPATIAL_PROJECTION.md), [UX_REDESIGN_REPORT.md](docs/development/UX_REDESIGN_REPORT.md)
and [USER_ACCEPTANCE_CHECKLIST.md](docs/development/USER_ACCEPTANCE_CHECKLIST.md).

**Light as an Event.** ScreenGlow is an open-source spatial lighting engine that turns the
screen, playback audio and events into physical light. The room is a programmable light
display of arbitrary geometry and resolution, driven by affordable hardware such as
LunaLight/SurpLife BLE lamps, without gateways, cloud services or vendor ecosystems.

This repository is the native Rust implementation. The Python application at
`/home/lexx/workspace/tests/ScreenGlow` is the behavioral reference; it is not needed to
build or run this one.

- Cheap hardware. Smart software.
- Configure the room, not the scenarios.

## Status

| Area | State |
| --- | --- |
| Portable core (geometry, sampling, Physical/cone/directional projection, Spatial Baking, color enhancement, compositor, events, calibration patterns, audio math, SurpLife encoder) | Complete; the reference models match all 53 golden vectors; the Physical model has its own semantic tests |
| Engine (independent capture, audio, composition, status and preview rates) | Complete; tested with fake backends |
| Latest-state device scheduler | Tested with emulated devices and at up to 20 writes/s on one LunaLight |
| BlueZ transport (pure-Rust D-Bus) | Discovery, GATT setup, segmented writes, reconnect and release verified on one LunaLight |
| X11 capture (RandR + XRender) | Complete; byte-identical to the reference C helper on this desktop |
| PipeWire playback monitor | Playback monitor verified on a live PipeWire sink |
| Desktop UI (egui) | Redesigned 2026-12-12; exercised on private Xvfb with emulated lights (screenshots in `docs/screenshots/`) |
| System tray | Linux StatusNotifierItem (`ksni`) verified on the session bus and the user's GNOME; Windows `tray-icon` cross-compiled, not yet run natively |

See [Linux hardware verification](docs/development/HARDWARE_VERIFICATION.md) for measurements and pending optical checks.

## Software Updates

**Settings → Software Updates** shows the installed and latest versions, release notes and download
progress. It also lets you check now, switch automatic checks (on by default) and automatic
installation (off by default), and choose the release channel (Stable or Prerelease).

**Update & Restart** saves everything, releases the lights, replaces only the distribution's own files
and restarts ScreenGlow as it was. A failed start rolls back to the previous version. Automatic
installation happens only when you quit, and never restarts the program. Only public release
information is requested; there is no telemetry or account. Release engineering is in
[RELEASE_PROCESS.md](RELEASE_PROCESS.md).

## Game Integration

Open **Settings → Game Integration** to enable the experimental SGLP v1 listener. Choose **Screen Capture**, **Native Game Lighting**, or **Automatic**, and set the **Listener Anchor** on the room plan. Automatic retains a fresh native producer and returns to the configured base when its field expires or it disconnects. Game events have separate permissions.

Use **Permissions and credentials** to approve applications, pair a trusted local sender, disconnect a session, or rotate the credential. The embedded listener is off by default and binds only to IPv4 loopback. A TCP port probe does not establish server identity. ScreenGlow does not automatically transfer credentials or launch a provider.

See the [isolated demo room](docs/sglp-demo/README.md), [integration report](docs/development/SGLP_INTEGRATION_REPORT.md), and [acceptance checklist](docs/development/SGLP_USER_ACCEPTANCE_CHECKLIST.md).


## Requirements (Linux)

- An X11 session (`DISPLAY` set; Wayland sessions are refused, as in the reference).
- OpenGL (Mesa or a vendor driver), libX11/libXcursor/libXrandr/libXi and libxkbcommon at
  run time (loaded dynamically by winit; no development headers are needed to build).
- BlueZ on the system bus for BLE lamps (optional: `--no-bluetooth`).
- For the tray icon: a StatusNotifier host (KDE, XFCE, Cinnamon; GNOME with the
  AppIndicator extension, shipped by Ubuntu). Without one the window minimizes normally.
- `pw-metadata`, `pw-record` (package `pipewire-bin`) and `stdbuf` for audio effects.
- Rust 1.95+ to build.

No Python, GTK, libdbus or libpipewire development packages are required.

## Build and run

```sh
cargo build --release
./target/release/screenglow                # opens the room editor
./target/release/screenglow --metrics      # also logs capture/composition/CPU/RSS/link stats
./target/release/screenglow-cli --headless --start --seconds 5 --no-bluetooth --metrics
```

`screenglow` and `screenglow-cli` share the code and options. On Windows `screenglow.exe` is a
GUI-subsystem program (no console window) and `screenglow-cli.exe` a console program for
terminals, headless runs and exit codes. Logs go to stderr and to a rotating file
(`$XDG_STATE_HOME/screenglow/logs/screenglow.log`, or `%LOCALAPPDATA%\ScreenGlow\logs`
on Windows; 2 MiB, two old files kept). Prebuilt binaries: `dist/linux-x86_64/` and
`dist/ScreenGlow-<version>-*.zip` with SHA-256 files. They need no installation: unpack them anywhere
and run them (see [installer-free use](INSTALLATION_FREE_USAGE.md)).

| Option | Meaning |
| --- | --- |
| `--start` | Start lighting immediately |
| `--tray` | Start hidden in the system tray (if the desktop has one) |
| `--autostart` | Login launch (written by Startup & Behavior): applies Start minimized, never takes focus |
| `--seconds <S>` | Close after S seconds |
| `--metrics` | Log metrics every 2 s (stderr) |
| `--config-root <DIR>` | Keep every file in an isolated profile below `<DIR>/screenglow` (overrides the standard locations) |
| `--import-python-config` | Re-import the Python `room.json` (never modified) |
| `--no-bluetooth` | Do not touch the system Bluetooth stack |
| `--headless` | Run the engine and devices without a window |
| `--save` | With `--headless`, save the configuration on exit |
| `--install-launcher` | Linux: add ScreenGlow and its icon to the application menu (the window does this at each start until removed) |
| `--remove-launcher` | Linux: remove the application menu entry and its icons and keep them removed |

SIGINT and SIGTERM close the window cleanly: settings are saved, capture and audio stop,
and every device link is disconnected before exit. Stop leaves the last color on a lamp; it
does not power lamps off.

Starting ScreenGlow again while it runs shows the existing window (login, `--tray` and
headless launches never take focus). **Settings → Startup & Behavior** sets login autostart,
Start minimized and the lighting state at startup (stopped by default).

With **Settings → Startup & Behavior → Minimize to the system tray** (on by default) minimizing hides
the window to the tray; the icon shows or hides it, and its menu starts or stops lighting and
quits. **Close button hides to the tray** (off by default) makes the close button hide too.
Lighting keeps running while the window is hidden.

## Configuration

The configuration lives in `${XDG_CONFIG_HOME:-~/.config}/screenglow/config.json`
(`%LOCALAPPDATA%\ScreenGlow\config.json` on Windows); state, logs and the SGLP token live in
`${XDG_STATE_HOME:-~/.local/state}/screenglow/` (subfolders of `%LOCALAPPDATA%\ScreenGlow` on
Windows). See [INSTALLATION_FREE_USAGE.md](INSTALLATION_FREE_USAGE.md) for every location, the
override priority and removal. A configuration of an earlier build in `screenglow-rs` is copied
once and the old folder is kept. If neither exists, the Python
`${XDG_CONFIG_HOME:-~/.config}/screenglow/room.json` is imported read-only: legacy
`address`/`transport` fields become typed `device` objects. Both versions can be installed side
by side without overwriting each other. The document is the reference JSON layout plus
`"format_version": 3` (older files are migrated explicitly and the original is kept in
`backups/config.vN.json`; see [SPATIAL_PROJECTION.md](docs/development/SPATIAL_PROJECTION.md)). Saves are atomic
(temporary file + rename) and debounced by 350 ms. Invalid documents are preserved as
`backups/config.json.invalid` or a numbered
backup. Unsupported versions remain in place and block writes. Headless Events and Static can
run without X11.

## First use

1. **+ Add → Light…**: search for Bluetooth lights, or add an emulated 18-point light to try
   everything without hardware (the full protocol runs in memory; no radio traffic). New
   lights start beside the active display with their light range matched to its height.
2. Drag displays, lights and the Listener Anchor on the plan. Dragging changes X and Y.
   Use the pane button to show or hide the inspector. Click once to select, or double-click
   an object or choose **Edit** to open its inspector. The **Room** page edits height, size,
   rotation, tilt, pixel layout and display alignment. Open **View** on the plan for
   independent **Side View**, **Light Mapping**, **Screen Field** and **Influence** controls.
   The inspector's visibility is saved with the configuration.
3. Pick a scenario in the toolbar (Cinema, Gaming, Music, Focus, Notifications, Ambient) and
   press **Start**. Scenarios only change engine settings, never the room.
4. **Calibrate** shows test images through the real projection; **Glow Events** edits
   events with a color picker, sliders, a target picker and a point Range Slider, and tests
   them immediately; **Settings** holds lighting, window/tray, audio, Bluetooth, Advanced
   (projection model, rates, raw expressions) and Diagnostics.
5. **Settings → Lighting → Color vibrance** strengthens clear color accents in the light
   while the ambient stays natural; **Shadow depth** deepens dark scenes. Both change the
   light live; 0 % is the natural look and **Natural colors (A/B)** compares instantly. Glow
   Events and Manual Override always keep their exact colors.

The system tray has separate **Start Lighting / Stop Lighting** and **Turn All Lights On / Off**
commands. Power requests work with the engine stopped, and the menu reports confirmations and
unavailable devices. See [tray verification](docs/results/tray-power/README.md).

## Development

```sh
cargo fmt --check
cargo clippy --workspace --all-targets
cargo test --workspace                 # 158 tests (one BlueZ read-only test ignored), no hardware needed
cargo bench -p screenglow-core         # portable-core benchmark (mirrors tools/benchmark.py)
SCREENGLOW_BENCH_ENHANCE=1 cargo bench -p screenglow-core   # same with vibrance/shadow at 100 %
cargo run --release -p screenglow-core --example color_enhancement   # integrated color scenes
cargo bench -p screenglow-devices      # latest-state scheduler under load
tools/check-reference-vectors.sh       # re-validates golden vectors against the reference
```

See [ARCHITECTURE.md](ARCHITECTURE.md), [PERFORMANCE.md](docs/development/PERFORMANCE.md),
[PORTING_REPORT.md](docs/development/PORTING_REPORT.md) and [HANDOFF.md](docs/development/HANDOFF.md).
