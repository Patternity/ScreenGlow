# Changelog

All notable changes to ScreenGlow are documented here. Versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- A hardware driver interface: light protocols are independent drivers selected by an identifier
  stored with each light. Existing configurations are used unchanged, and version 0.1.0 can still open
  configurations with lights of newer drivers.
- A macOS port for Apple silicon (macOS 14 or later), not tested with real lights yet: capture of displays, windows and
  playback audio with ScreenCaptureKit, lights over CoreBluetooth, a menu bar item and the start at login. See
  [docs/MACOS.md](docs/MACOS.md).
- Optional automatic power in **Settings → Lights & Power**: turn the lights on when ScreenGlow starts, off when
  it exits, and together with the master lighting control. All three are off by default, also in existing
  profiles.
- A developer guide for hardware drivers, [docs/HARDWARE_DRIVER_DEVELOPMENT.md](docs/HARDWARE_DRIVER_DEVELOPMENT.md).

### Changed

- The main window is a lighting canvas. Modes, power, brightness, zoom and view options are luminous controls
  inside the room view; the floor and walls show the light of your lamps. Decoration rests while the window is
  minimized or hidden.
- All technical options moved from the side and top panels to a settings window, opened with the gear:
  room and objects, lights, calibration, lighting, capture source (with **Follow active window**), audio,
  Glow Events, game integration and the application itself.
- The **To tray** button is gone; minimizing, closing and the tray icon work as before.
- A light that cannot work as configured (unknown driver, invalid address, Bluetooth disabled with
  `--no-bluetooth`) shows the reason instead of retrying forever.
- A power request that could not be carried out within 8 seconds is dropped instead of being sent when the
  light returns later. Reconnecting no longer repeats earlier power commands, except to keep a light off.
- The number of points follows what the hardware reports, also when it is lower than before.
- A power command whose answer was lost is checked against what the light reports after reconnecting.
- Found lights appear while other drivers are still searching, and a search ends after 10 seconds per driver.

### Fixed

- A light whose disconnect failed or timed out is not connected again before it is confirmed free.
- Two spellings of one Bluetooth address are recognized as the same light.
- A discovered light that could not be saved no longer blocks saving the room; it is not added.
- Closing the application no longer waits without limit for a light that does not answer.
- A lamp is only treated as disconnected when BlueZ says so explicitly. A cancelled connection that BlueZ
  completes later is ended before the lamp is used again, also if BlueZ needs longer than a D-Bus call may take.
- One light that hangs while it is searched for, connected or closed no longer affects lights of other drivers.

## [0.1.0] - 2026-12-15

First public release.

### Added

- Native Linux (X11) and Windows x64 application with a room editor, plan and side views, light
  mapping, calibration test images and diagnostics.
- Universal pixel geometry and point layouts, spatial baking and a physical display projection.
- Physical surface sampling (default) and Traditional Ambilight sampling with black-bar removal.
- Virtual lighting field and lighting compositor for screen, audio and event layers.
- Whole-display and single-window capture on Linux and Windows; several displays per room.
- Audio-reactive lighting from the playback stream (PipeWire, WASAPI).
- Glow Events, color vibrance and shadow depth.
- Persistent editable presets: Cinema, Gaming, Music, Focus, Notifications and Ambient.
- Collapsible control panel, lighting power button, application icon and system tray integration.
- Bluetooth LE support for SurpLife-protocol lights (BlueZ on Linux, WinRT on Windows) and
  emulated lights.
- Embedded, opt-in SGLP v1 listener with permissions and credential management.
- Installer-free per-user storage, login autostart and single-instance launch.
- Signed, transactional software updates from the official `Patternity/ScreenGlow` releases, with
  rollback.

### Changed

- Licensed under the GNU General Public License version 3 only (`GPL-3.0-only`).

[0.1.0]: https://github.com/Patternity/ScreenGlow/releases/tag/v0.1.0
