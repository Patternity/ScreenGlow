# ScreenGlow on macOS

**State: builds, passes the tests and starts on macOS 26, not used with lights yet.** This was checked on a virtual Mac
of GitHub Actions: the window is drawn, the display is recognized, the item in the menu bar appears, and the program
ends cleanly. Whether capture, sound, Bluetooth and the permission dialogs work as intended has to be found out on real
hardware. The checklist is at the end.

## Requirements

macOS 14 or later on Apple silicon. There is no Intel build.

## Build

On a Mac:

```sh
xcode-select --install          # once: the command line tools are enough, Xcode is not needed
rustup target add aarch64-apple-darwin
tools/package-macos.sh dist/macos
open dist/macos/ScreenGlow.app
```

GitHub Actions does the same for every push, on a Mac with Apple silicon: it runs the tests, starts the
application for a few seconds and keeps `ScreenGlow.app` with the run. That Mac has no lamps and nobody to grant
permissions, so it cannot replace the checklist below.

On Linux, `ZIG=… tools/macos-from-linux.sh check` runs Clippy for macOS and `… build` links a test build without an
Apple SDK; its comments say how and what that cannot find out. `RCODESIGN=… tools/package-macos.sh OUTPUT --prebuilt
target/aarch64-apple-darwin/release` packs it.

## How it works

| Part | macOS |
| --- | --- |
| Displays and single windows | ScreenCaptureKit, scaled by the system to 512 × 288 and averaged to the capture frame |
| Playback audio | ScreenCaptureKit, without ScreenGlow's own sound; never a microphone |
| List of displays and windows, pointer | Core Graphics |
| Lights | CoreBluetooth |
| Tray | an item in the menu bar; no Dock icon while the window is hidden |
| Start at login | a launch agent, `~/Library/LaunchAgents/org.patternity.screenglow.plist` |
| Settings, state, credentials | `~/Library/Application Support/ScreenGlow` |
| Logs, cache | `~/Library/Logs/ScreenGlow`, `~/Library/Caches/ScreenGlow` |
| Updates | by hand: replacing files inside a signed application would break its signature |

## Differences to know

- **Permissions.** macOS asks for Bluetooth and for screen recording, which includes the playback audio. Without them
  ScreenGlow runs and says what is missing. After screen recording was allowed, ScreenGlow has to be started again.
- **Identity of lights.** macOS hides Bluetooth addresses. SurpLife lamps are expected to repeat theirs in their
  advertisement; ScreenGlow uses it if the advertised name confirms it, so the same profile works on every system.
  Otherwise the lamp is stored with the UUID this Mac assigned, and a profile from Linux or Windows does not know
  it. Which of the two happens is not verified yet.
- **Displays** are named by vendor, model and serial number (`mac:610-a050-…`). A profile from another system keeps its
  room, but its display has to be assigned to the Mac's once.
- **OpenGL.** The window uses the same renderer as on the other systems. Apple marks OpenGL as deprecated.

## Checklist for the first run

1. The application opens, draws the canvas, and stays responsive while it is resized and moved between displays.
2. Permission dialogs appear with the right texts. A refusal leads to a message, not to a crash.
3. The lamp is found. Its stored identity is an address or a UUID: see **Settings → Diagnostics → Links**.
4. Colors, point order, power on and off, reconnecting after the lamp was switched off, release after quitting.
5. The lamp is free for another application directly after ScreenGlow ended, with **Quit**, with the window's close
   button and from the menu bar.
6. Capture of a display, of the active window and of a pinned window; a second display; changing the resolution.
7. Reaction to music, also after the output changed, for example to headphones.
8. Hiding and showing from the menu bar, the Dock icon, and opening ScreenGlow again while it is hidden.
9. Start at login, with and without **Start minimized**.
10. With the window hidden for several minutes the lights follow the screen as smoothly as before. Activity Monitor
    shows "No" in the column "App Nap".
11. CPU and memory in Activity Monitor while visible, hidden and for an hour with **Follow active window**.
