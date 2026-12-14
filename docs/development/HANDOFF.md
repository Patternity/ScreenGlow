# Handoff

See [Windows handoff](WINDOWS_HANDOFF.md) and [Windows port report](WINDOWS_PORT_REPORT.md) for the MSVC build, Proton checks and pending native validation.

**Latest stage (2026-12-13):** [COLOR_ENHANCEMENT_REPORT.md](COLOR_ENHANCEMENT_REPORT.md):
live Color vibrance / Shadow depth (defaults 0 %, user approved them on the LunaLight and
keeps 100 % / 100 % in their own config), the capture-size study (128×72 kept) and
minimize-to-tray (`tray.rs`, `--tray`). Measurements: `docs/results/color-enhancement/`.
Builds were repackaged; the previous package is in `dist/previous-2026-12-12-1613/`, and the
Windows ZIP is also in `~/common/ScreenGlow-windows-x86_64.zip`.

The workspace disk (`/home/lexx/workspace`, `/dev/sdb2`) is about 98 % full: build with
`CARGO_INCREMENTAL=0`, and clear `target/*/incremental` if a build runs out of space.

**Stage 2026-12-12:** [SPATIAL_PROJECTION.md](SPATIAL_PROJECTION.md),
[UX_REDESIGN_REPORT.md](UX_REDESIGN_REPORT.md), [USER_ACCEPTANCE_CHECKLIST.md](USER_ACCEPTANCE_CHECKLIST.md)
and the Russian session report `FINAL_SESSION_REPORT.md`. Builds: `dist/linux-x86_64/`,
`dist/windows-x86_64.zip` (+ `.sha256`); the previous Windows package is in
`dist/previous-2026-12-12-0510/`. Screenshots: `docs/screenshots/`.

UI automation used a private Xvfb (`:97`), the `xtest_input` example (click, drag, scroll,
keys, resize, focus) and the `clipboard_probe` example (an external X11 clipboard client).
`power_off` (screenglow-devices example) powers lights off through the production scheduler
without drawing anything and releases them.

See [Linux hardware verification](HARDWARE_VERIFICATION.md) for the physical LunaLight session and desktop measurements.

See the [independent audit](AUDIT_REPORT.md), [physical hardware checklist](HARDWARE_CHECKLIST.md), and [Windows port plan](WINDOWS_PORT_PLAN.md).

The Rust implementation is self-contained in `/home/lexx/workspace/development/ScreenGlow`.
The Python reference at `/home/lexx/workspace/tests/ScreenGlow` was not modified and is only
needed to re-validate golden vectors (`tools/check-reference-vectors.sh`).

## Where things are

| Path | Contents |
| --- | --- |
| `crates/screenglow-core` | Portable core and the engine (`src/engine/`) with platform traits |
| `crates/screenglow-core/tests` | `parity.rs` (53 golden vectors), `reference_tests.rs` (ported Python tests), `engine.rs` (scheduling, color controls) |
| `crates/screenglow-core/src/enhance.rs`, `examples/color_enhancement.rs` | Selective Accents, dark guard, Shadow depth; integrated rerun of the research scenes |
| `crates/screenglow-core/benches/core.rs` | Port of `tools/benchmark.py` with allocation counting |
| `crates/screenglow-devices` | Latest-state scheduler (`driver.rs`), SurpLife session (`link.rs`), emulated transport (`simulated.rs`), BlueZ (`bluez.rs`) |
| `crates/screenglow-platform` | `linux/x11.rs`, `linux/pipewire.rs`, `linux/process.rs`; examples `x11_probe`, `pipewire_probe`, `xtest_input`, `clipboard_probe`, `capture_size` |
| `crates/screenglow-app` | `lib.rs` (wiring, signals, headless, logging), `main.rs`/`cli_main.rs` (GUI and console entry points), `bootstrap.rs`, `app.rs` (window, toolbar, panels, dialogs), `room.rs` (plan), `elevation.rs` (side view, display map), `inspector.rs`, `events_ui.rs`, `calibration_ui.rs`, `settings_ui.rs`, `widgets.rs`, `names.rs`, `alignment.rs`, `logging.rs`, `theme.rs`, `tray.rs` |
| `.claude/skills` | Project skills used for this port: rust-port, rust-best-practices, rust-review |

## Everyday commands

```sh
cargo build --release && ./target/release/screenglow --metrics
cargo test --workspace
cargo clippy --workspace --all-targets
cargo bench -p screenglow-core && cargo bench -p screenglow-devices
tools/check-reference-vectors.sh
```

## Safe testing without touching the user's setup

- Always pass `--config-root <scratch dir>` when experimenting: the standard profile is the
  user's real room (`~/.config/screenglow/config.json`, migrated once from `screenglow-rs`), which
  references a real lamp. Only one instance runs per profile, and override profiles never touch
  login autostart. See [INSTALLATION_FREE_USAGE.md](../../INSTALLATION_FREE_USAGE.md).
- Use `--no-bluetooth` and emulated devices (`"device": {"transport": "sim", "value": "sim-1"}`
  or **Devices → Add Emulated Device**).
- `--headless --start --seconds N --metrics` runs the engine without a window.
- For GUI checks without disturbing the desktop, run a private Xvfb (`Xvfb :97 …`), start the
  app with `DISPLAY=:97`, drive it with the `xtest_input` example and capture with `xwd`.
- The tray registers on the session bus as `org.kde.StatusNotifierItem-<pid>-1`; drive it with
  `busctl --user call … org.kde.StatusNotifierItem Activate ii 0 0` and the `com.canonical.dbusmenu`
  `Event` method. A private `dbus-daemon --session` without a watcher tests the no-tray path.
- Read-only live checks: `cargo run --release -p screenglow-platform --example x11_probe -- <dir>`,
  `--example pipewire_probe`, and `cargo test -p screenglow-devices -- --ignored` (BlueZ object
  list only).

## Hardware session checklist (when a lamp may be used)

1. Make sure no other controller (phone, Python ScreenGlow) is connected to the lamp.
2. Add the lamp from **Devices → Search**; confirm the link reports 18 zones.
3. Start with **Static** base: check color, then the Top confirmation on the two upper points
   (with Reverse Pixel Order toggled, Top must follow the geometry).
4. Power Off/On from the Room tab; confirm the status line shows the confirmed state.
5. Screen base at 30 FPS: status should show ~20 Hz writes, `overwritten` growing, `pending`
   0/1 (`--metrics`).
6. Walk out of range or power-cycle the lamp: Retrying → Connected again with the latest color.
7. Stop: link goes Disconnecting → Disconnected; the lamp keeps its last color.
8. Switch the default audio output with Audio Effects on: one amber confirmation, envelope resets.

Record results in `PERFORMANCE.md` ("Physical BLE") and move the items out of
"Pending hardware verification" in `PORTING_REPORT.md`.

## Natural next steps

- Measure the GUI on the GPU desktop; consider rendering only the canvas region on preview
  changes if CPU is noticeable.
- Windows backends behind the existing traits (see ARCHITECTURE.md, "Windows preparation").
- Replace the PipeWire subprocesses with a native binding once libpipewire headers are
  available; the `AudioMonitor` trait stays.
- Typed backend errors if diagnostics need cause chains.
- The Network Event API can feed `Command::EmitEvent` (or a richer event command) into the
  same engine; events already work independently of video frames and in Events-only mode.
