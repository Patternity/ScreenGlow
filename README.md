<p align="center">
  <img src="assets/icons/screenglow-256.png" width="128" height="128" alt="ScreenGlow icon">
</p>

# ScreenGlow

**ScreenGlow brings the colors and events of your screen into the physical space around you.**

ScreenGlow is a native Linux and Windows application that drives Bluetooth LE lights from what
your screen shows and what your computer plays. You describe your room once: where your displays
are, and where each light and each of its individually addressable points stands. ScreenGlow then
renders light for every point from its real position in the room.

ScreenGlow is developed by [Patternity](https://github.com/Patternity) and licensed under the
[GNU GPL version 3](LICENSE).

## How it differs from monitor-edge Ambilight

A conventional Ambilight system glues an LED strip to the back of a monitor and copies the color of
the nearest screen edge to each LED. ScreenGlow treats the room as the display:

- **Arbitrary placement.** Lights can stand anywhere: beside, behind or in front of a display, at any
  height, rotation and tilt. Each point samples the part of the image that faces it physically.
- **Independently addressable points.** A light with 18 points gets 18 colors, ordered by its real
  geometry, instead of one averaged color.
- **Several displays in one room.** Each display has its own position and size, and lights near
  several displays blend them.
- **Two sampling models.** *Physical surface* (default) samples the whole display with a continuous
  kernel per light point. *Traditional Ambilight* reproduces the classic edge sampling, with optional
  black-bar removal.

## Features

- Spatially aware lighting from a whole display or a single window, on Linux (X11) and Windows.
- Room editor with a plan and side view, light mapping, calibration test images and diagnostics.
- Audio-reactive lighting from the playback stream (PipeWire on Linux, WASAPI on Windows).
- Glow Events: colored light events with a target, range and timing, testable instantly.
- Color vibrance and shadow depth controls; 0 % keeps the natural colors exactly.
- Editable, persistent presets: Cinema, Gaming, Music, Focus, Notifications and Ambient.
- A main window that is a lighting canvas: the room glows in the colors your lights show, with the modes,
  the power symbol and the view controls drawn into it. Everything technical has its own settings window.
- A system tray icon; hidden, ScreenGlow draws nothing and the lighting goes on.
- Optional power control: switch the lights on when ScreenGlow starts, off when it exits, or together with
  the lighting. All of it is off until you turn it on.
- Login autostart, single-instance launch and installer-free use: unpack and run.
- Signed software updates from this repository's GitHub releases, installed transactionally with
  automatic rollback.
- An embedded, opt-in [SGLP](https://github.com/Patternity/sglp) v1 listener (see below).
- Emulated lights, so everything can be tried without hardware.

## Supported hardware and tested environments

ScreenGlow talks directly to Bluetooth LE lights that use the **SurpLife** protocol (lights that
advertise themselves as `IOTBT…`), without a gateway, cloud service or vendor account.

| Tested | Details |
| --- | --- |
| Light | One LunaLight lamp (SurpLife protocol, 18 addressable points) |
| Linux | Ubuntu 24.04, X11 session (GNOME/Mutter), BlueZ 5.72, PipeWire, NVIDIA RTX 3070 Ti, two displays |
| Windows | Native Windows x64, manually tested by the maintainer with the same light |

Other SurpLife lights may work but have not been tested, and other Bluetooth lighting protocols are
not supported yet. There is no claim of universal hardware compatibility. If you have a light that
does not work, please [open an issue](#reporting-issues).

**Not supported:** Wayland sessions (ScreenGlow needs X11 on Linux), 32-bit builds, ARM on Linux and Windows.

**In preparation:** macOS 14 or later on Apple silicon. The port builds and starts on a Mac, but screen
capture, sound and real lights have not been tested there yet; see [docs/MACOS.md](docs/MACOS.md).

## Quick start

1. Download the archive for your system from the
   [latest release](https://github.com/Patternity/ScreenGlow/releases/latest).
2. Unpack it anywhere and start ScreenGlow (see below).
3. Click **Add a light** at the bottom of the window. Search for your Bluetooth light, or add an
   **emulated light** to try ScreenGlow without hardware.
4. Drag the display and the lights on the room plan to match your room. Double-click an object to edit
   its height, size, rotation, tilt and point layout.
5. Pick a mode at the top and press the power symbol on the left to start the lighting.

The gear opens the settings window. Its **Calibration** page shows test images through the real mapping, so you can check that each light shows the
part of the screen you expect.

### Linux (x86_64)

```sh
unzip ScreenGlow-0.1.0-linux-x86_64.zip
./ScreenGlow/screenglow
```

Requirements: an **X11** session, OpenGL, BlueZ for Bluetooth lights, and the PipeWire tools
`pw-record` and `pw-metadata` (Debian/Ubuntu package `pipewire-bin`) for audio effects. The tray icon
needs a StatusNotifier host (KDE, XFCE, Cinnamon, or GNOME with the AppIndicator extension).

The first start adds ScreenGlow to your application menu for your user only;
`./screenglow --remove-launcher` removes it. `./screenglow-cli` is the console entry point for
diagnostics and headless runs (`--help` lists the options).

### Windows (x64)

Extract `ScreenGlow-0.1.0-windows-x86_64.zip` to any folder you can write to and open
`screenglow.exe`. No installer or administrator rights are needed. Requirements: Windows 10
version 2004 or later and Bluetooth LE for physical lights. The executables are not code-signed with a
Windows certificate, so SmartScreen may ask for confirmation on first start.

### Bluetooth

- Turn Bluetooth on in the operating system. Pairing is not needed; ScreenGlow connects directly.
- Close the vendor's phone app or anything else connected to the light: a BLE light usually accepts
  one connection at a time.
- Keep the light within a few meters of the computer's Bluetooth adapter.
- On Linux, ScreenGlow uses BlueZ over the system D-Bus; your user must be allowed to use Bluetooth.

### Where settings are stored

Settings live in `~/.config/screenglow/` and state and logs in `~/.local/state/screenglow/` on Linux
(XDG variables are honored), and in `%LOCALAPPDATA%\ScreenGlow\` on Windows. Nothing is written next to
the program. See [installer-free use](INSTALLATION_FREE_USAGE.md) for every location and for removal.

## Game integration (SGLP)

ScreenGlow includes an embedded listener for the
[ScreenGlow Lighting Protocol](https://github.com/Patternity/sglp) (SGLP) v1, a permissively licensed
protocol that lets a local game describe light relative to its camera: a directional lighting field
and discrete lighting events. ScreenGlow maps it into your room.

What is implemented: the listener (off by default, IPv4 loopback only), per-application permissions,
credential pairing and rotation, and the choice between screen capture, native game lighting or
automatic switching (**Settings → Game Integration**). What is not available yet: integrations in
actual games and engine SDKs. The SGLP repository includes a hardware-free demo sender for
developers.

## Troubleshooting

| Problem | What to try |
| --- | --- |
| "ScreenGlow requires a native X11 session" on Linux | Log in to an X11 session ("GNOME on Xorg" or similar). |
| The light is not found | Check that Bluetooth is on, close other apps connected to the light, move closer, search again. |
| The light connects but stays dark | Check that the lighting is started and that the light is not marked "off" in the room. Right-click it to switch it on, or use **Turn All Lights On** in the tray menu. |
| Colors appear on the wrong points | Use **Settings → Calibration** and adjust the light's position, rotation or point order. |
| No audio effects on Linux | Install `pipewire-bin` (`pw-record`, `pw-metadata`). |
| No tray icon | Install a StatusNotifier host, for example the GNOME AppIndicator extension. Without one the window minimizes normally. |

Logs: `~/.local/state/screenglow/logs/screenglow.log` on Linux, `%LOCALAPPDATA%\ScreenGlow\logs` on
Windows. Run `screenglow-cli --metrics` to log capture, composition, CPU and device statistics.

## Known limitations

- Only SurpLife-protocol Bluetooth LE lights are supported, and only one model has been tested.
- Linux requires X11; Wayland is not supported. macOS is in preparation and not tested with real lights.
- Stopping the lighting leaves the last color on a light. It switches the light off only with **Settings →
  Lights & Power → Synchronize light power with the master lighting control**.
- Lights are switched off at exit, if you chose that, only when ScreenGlow itself ends: by quitting or a
  termination signal. If the system shuts down and ends it at once, the lights stay on.
- Game integration needs games or mods that speak SGLP; none ship yet.
- Windows executables are not Authenticode-signed. Release archives are verified by ScreenGlow's own
  signed release manifest instead.
- An automatic update between two public releases can first be observed when the next release after
  0.1.0 is published.

## Building from source

Requirements: Rust 1.95 or newer (the releases use 1.97.1) and Git. No system development packages
are needed on Linux; every dependency, including SGLP, is fetched by Cargo from public sources.

```sh
git clone https://github.com/Patternity/ScreenGlow.git
cd ScreenGlow
cargo build --locked --release -p screenglow-app
./target/release/screenglow
```

Checks used for every release:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
```

Windows binaries can be built natively with the MSVC toolchain, or cross-compiled from Linux with
`tools/build-windows.sh` (cargo-xwin and LLVM). Release packaging and signing are described in
[RELEASE_PROCESS.md](RELEASE_PROCESS.md), the update protocol in [UPDATE_PROTOCOL.md](UPDATE_PROTOCOL.md)
and the code structure in [ARCHITECTURE.md](ARCHITECTURE.md). Engineering reports from development are
kept in [docs/development](docs/development/).

## Adding support for new lighting hardware

New light protocols are welcome. Each protocol is a self-contained driver behind a small internal
interface, over any transport it needs: adding one does not change the lighting engine, the device
scheduler or other drivers. [Writing a hardware driver](docs/HARDWARE_DRIVER_DEVELOPMENT.md) explains
the contract with a complete example.

ScreenGlow's development contributed to [EngiScrolls](https://patternity.github.io/engiscrolls/), an
open platform for reproducible engineering methods written for developers and AI coding agents. An
engineering scroll can guide a contributor, or an agent working on the contributor's behalf, through a
repeatable procedure: capturing a device's protocol, writing an encoder with tests, adding a transport
and verifying the result on real hardware. A ScreenGlow-specific hardware integration scroll is
**planned** and not published yet. Scrolls make such work more systematic; they cannot guarantee that
every device can be supported.

## Contributing

Bug reports, hardware reports and pull requests are welcome. Please read
[CONTRIBUTING.md](CONTRIBUTING.md) first.

## Reporting issues

Report bugs and hardware compatibility results through
[GitHub Issues](https://github.com/Patternity/ScreenGlow/issues). Include your ScreenGlow version,
operating system, desktop session, light model and the relevant part of the log. Report security
vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

ScreenGlow is free software: you can redistribute it and/or modify it under the terms of the
GNU General Public License version 3 only (`GPL-3.0-only`). See [LICENSE](LICENSE).

Third-party components keep their own licenses; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
SGLP is licensed separately under `MIT OR Apache-2.0`.

Patternity intends to offer separately negotiated commercial licenses, for parties that need rights
beyond the GPL, for code whose copyright it holds. No such license program exists yet.

The ScreenGlow name and icon identify the official Patternity project. Builds made by others from this
source are welcome under the GPL but are not official releases and are not endorsed by Patternity.
Official releases are published only in this repository and are signed with the release key listed in
[RELEASE_PROCESS.md](RELEASE_PROCESS.md).
