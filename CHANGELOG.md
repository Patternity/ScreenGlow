# Changelog

All notable changes to ScreenGlow are documented here. Versions follow
[Semantic Versioning](https://semver.org/).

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
