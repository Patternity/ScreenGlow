# Minimal Controls and Editable Presets

## Interface

The room workspace has a large, circular lighting-engine control with a drawn power symbol, state-specific color, hover and press feedback, and an accessible name. The adjacent chevron toggles the main control panel. Both controls have their own hit targets above the room canvas. The panel defaults to collapsed. When expanded, it exposes presets, brightness, source and window controls, the Add menu, inspector access, and tray actions when available.

The power button sends the same engine command as the previous Start/Stop button. Device power commands and the saved device power latch remain independent. Clicking the room canvas and using its tools continue to work in either layout.

## Preset ownership and storage

Cinema, Gaming, Music, Focus, Notifications, and Ambient have permanent lowercase identifiers. A selected preset owns brightness, saturation, Color Vibrance, Shadow Depth, temporal smoothing, spread, audio modulation enable/strength/sensitivity, decorative effects, static color, and lamp confirmations. Presets retain their original Screen/Static/Events base content and capture/composition rates so Music, Focus, and Notifications keep their intended behavior. Changing spread can rebuild spatial mappings, and a switch to an Events or Static base can suspend screen capture.

The SGLP/Ambilight selector, display and window capture bindings, capture preferences outside the inherited preset rates, sampling model, projection settings, geometry, hardware configuration, device power intent, event rules, audio routing, credentials, application/window settings, and panel visibility are global. A cosmetic-only profile switch reuses the baked geometry.

Settings take effect live. Switching presets captures unsaved changes before applying the destination profile. The existing debounce and atomic writer save changes, and orderly shutdown flushes pending edits. Factory values are implicit on disk until customized. The selected ID and independent overrides are stored in the same configuration. A preset's right-click menu asks for confirmation before resetting just that preset. Resetting the active preset applies immediately.

## Migration

Configuration format 4 preserves the original through the existing versioned backup process. Format 3 had no authoritative selected preset ID. Migration leaves the current effective lighting intact and the active preset unset until the user chooses one. Each missing profile starts from its factory values. Partial profiles fill omitted fields from that preset's own defaults. Unknown preset identifiers are ignored. The panel defaults to collapsed when the preference is absent.

## Verification

- Rust 1.97.1. Formatting and strict all-target/all-feature Linux Clippy passed. The Linux release-profile workspace suite passed 317 tests with 3 environment-dependent tests ignored. Debug linking exhausted the workspace filesystem, so final checks and builds used a copy of the existing build cache on a separate filesystem.
- All 53 legacy vectors matched the read-only Python reference. Focused coverage checks preset independence, atomic persistence and restart, reset scope, v3 backups, partial and unknown IDs, panel visibility, cosmetic switching without geometry invalidation, and engine restart with a device power-off latch.
- Isolated Linux X11/Xvfb visual smoke test with Bluetooth disabled. Checked collapsed and expanded layouts, start and stop, a 760 × 520 window, two independently edited presets, restart restoring Cinema at 35% and the expanded panel, and right-click reset of inactive Gaming while leaving Cinema selected.
- Windows x86-64 MSVC release cross-build succeeded. Both PE subsystems and the ZIP were verified. LLD reported missing Microsoft CRT PDBs (LNK4099). Native Windows appearance, desktop tray operation, and hardware behavior are pending hardware acceptance. The visual smoke test used emulated room objects and never connected to the physical lamp.

## Source and artifacts

Baseline revision: `472585f981ac5ea586256013c585a50e001af308`.

Signed implementation commit: `64a190f71ee1665a873f7a95fba02c24bf73c0d3`.

Signed follow-up commit and build source: `eecaa1333ea53f8b80d527f46341bcd39eca1b09`.

Development builds live in `dist/minimal-controls-and-presets-eecaa13/`. The Linux directory contains the desktop and CLI executables. The Windows ZIP contains both x86-64 MSVC executables. These files are local development artifacts without release signing.

| Artifact | SHA-256 |
| --- | --- |
| `linux-x86_64/screenglow` | `3fcc306f448bddaf45bb5270b3f422f105f7d831aaba516f14d3b778eced73a0` |
| `linux-x86_64/screenglow-cli` | `44fc22cca3c3700b0f8102735a6e0d7a44a6ebd348fd21e00f05d6bfbab0f359` |
| `windows-x86_64/screenglow.exe` | `2472bfadda9c743e57fffbaed9a11282af49eacdb6a03657cc5bcf2c059a608c` |
| `windows-x86_64/screenglow-cli.exe` | `d32b0df2c2f34b97a7f066c339efbdf8bad437acb535a5530a90e4213379513c` |
| `ScreenGlow-windows-x86_64.zip` | `f03e9df4144b0c3039feb90a6ae351b76810c35f4d1544ad1d1284e531a58f66` |
