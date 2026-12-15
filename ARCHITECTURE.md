# Architecture

See the [independent spatial and performance audit](docs/development/PERFORMANCE_REGRESSION_AUDIT.md) for measured repaint costs, plan reuse and release verification.

See [Windows handoff](docs/development/WINDOWS_HANDOFF.md) and [Windows port report](docs/development/WINDOWS_PORT_REPORT.md) for the MSVC build, Proton checks and pending native validation.

## Principles carried over

Keep it simple. Bake the geometry, render only the light. Compose independently, share common
computation. Deliver the latest state, not obsolete frames. Do not compute what nobody
consumes. Configure the room, not the scenarios. Measure before optimizing.

## Stage 2026-12-12 additions

- `projection::bake_physical`: the Physical Display projection (default). Rows depend only
  on point height (and the light's `vertical_fit`); distance blurs, widens and attenuates.
  The reference cone and directional sphere remain as `ProjectionModel::Cone` and
  `ProjectionModel::Directional`; the projection model is independent of the lighting mode.
  See [SPATIAL_PROJECTION.md](docs/development/SPATIAL_PROJECTION.md).
- `spatial::light_mapping`: the exact per-point lookups of one light for the editor, from the
  same `bake_device` code as the plan.
- `masks::MaskSpec::Span`: normalized physical ranges (`span:LOW,HIGH`) with
  `Masks::physical_order`; existing masks unchanged.
- `events`: `EventBlend::{Soft, Replace}` envelopes, `PulseOutcome` from `trigger`,
  recommended rule for new events.
- `calibration::Pattern`: synthetic 128×72 test images. `Command::Calibrate` makes the engine
  sample a pattern instead of capturing; device publishing follows the "send to lights" flag.
- `Command::TestEvent(EventRule)`: an unsaved event through the normal event path, with an
  `EventReport` (status, lights, points) in `EngineView`. The view also carries the current
  palette and band count while the preview is visible.
- `config`: format 2 with an explicit v1 migration that keeps `config.v1.json`.
- `screenglow-app` is a library with two binaries (`screenglow`, GUI subsystem on Windows;
  `screenglow-cli`, console), a rotating file logger, and UI modules: `room` (plan, zoom/pan,
  rotation handles, mapping overlay), `elevation` (side view and display map), `inspector`,
  `events_ui`, `calibration_ui`, `settings_ui`, `widgets`, `names`, `alignment`. The canvas and the
  settings window are described in [The canvas and the settings window](#the-canvas-and-the-settings-window).

## Stage 2026-12-13 additions

See [COLOR_ENHANCEMENT_REPORT.md](docs/development/COLOR_ENHANCEMENT_REPORT.md).

- `sampling::Sampler::sample_with_accents`: the legacy traversal plus fixed-size
  `AccentStats` (accent centroid, support, chroma and peak sums per band and region). The
  legacy `sample` shares the traversal and does no accent work.
- `enhance`: `enhance_palette` (Selective Accents on the three region cells of each palette
  row, ambient untouched, dark guard against the natural peak) and `shadow_depth`
  (ratio-preserving tone curve). `spatial` applies `enhance_palette` in `refresh_palette`
  and `shadow_depth` on screen-derived lookups before adjustment, smoothing and overlays.
- `PaletteInput { accents, vibrance }` and its revision drive palette refresh; `BaseKey`
  includes vibrance and shadow depth. Baked plans never depend on them. The engine
  re-analyzes the held capture (`ensure_accents`) when vibrance is first enabled.
- `Settings::{color_vibrance, shadow_depth, minimize_to_tray, close_to_tray}`; format
  version unchanged (missing fields default).
- `screenglow-app::tray`: one `Tray` API (actions over a channel, a wake closure that
  repaints egui) over `ksni` StatusNotifierItem on Linux and `tray-icon` on Windows. The app
  hides the window with `ViewportCommand::Visible(false)`; eframe keeps running `logic`, so
  the tray, signals and engine view work while hidden. `--tray` starts hidden.
- `X11Display::open_with_size` (experiment only; `open()` stays 128×72).

## Stage 2026-12-14: storage, startup and single instance

See [STARTUP_AND_STORAGE_REPORT.md](docs/development/STARTUP_AND_STORAGE_REPORT.md) and
[INSTALLATION_FREE_USAGE.md](INSTALLATION_FREE_USAGE.md).

- `core::config::paths`: the one source of storage locations. `BaseDirectories` (XDG
  variables validated as absolute, `HOME` with the password database as fallback, Local
  AppData) feeds `ConfigPaths::standard(Platform, …)` for Linux (XDG), Windows (one
  `%LOCALAPPDATA%\ScreenGlow` root) and macOS (layout only). `ConfigPaths::under` gives an
  isolated `--config-root` profile. Fields: `config`, `backups`, `state`, `logs`,
  `credentials`, `data`, `cache`, `runtime`, `python` (import only), `legacy` and `profile`.
  `create_private_dir` creates on demand with 0700 on Unix. Nothing derives from the
  executable or the working directory. The app resolves Local AppData with the Known Folder
  API (`storage::resolve`) before logging starts.
- `core::config::migration::migrate_legacy` copies `screenglow-rs/config.json` and its
  backups once (temporary file + rename, permissions and mtime kept, `config.json` last). It
  reports `NotNeeded`, `Copied`, `Kept` (canonical exists, nothing merged) or `Failed` (the app
  keeps using the legacy file for the session). Version and invalid-file backups now go to
  `backups/`.
- `screenglow-sglp::credential`: the token lives in `credentials/` (0700 directory, 0600 file;
  on Windows a protected user-only DACL on the directory, inherited by files). Every write and
  read verifies the file's DACL: allow entries may name only the user, LocalSystem or
  Administrators. `adopt_legacy` copies a private legacy token. Wire format and client
  discovery (`read_token_file`) are unchanged.
- `core::state::AppState` (`state/state.json`, versioned, atomic, recoverable): the lighting
  state the user last chose and the devices explicitly switched off. A newer file is never
  overwritten.
- `DeviceOutput::latch_power` with `Engine::restore_power_off`: a restored off-latch holds
  frames without any power command (driver revision 0) until the next explicit request.
  Explicit requests of the session win.
- `StartupSettings { launch_at_login, start_minimized, lighting }` in the configuration (the
  intent; registration is read back from the OS).
- `screenglow-app::autostart`: a `Backend` trait (`read`/`write`/`remove`) with an XDG
  `screenglow.desktop` (Desktop Entry Exec quoting and escaping, `X-ScreenGlow-Autostart`
  ownership mark, `Hidden`/`X-GNOME-Autostart-enabled` respected) and the HKCU Run value
  (`StartupApproved` respected). `Status` compares the registered executable with
  `gui_executable()` to detect stale paths. A same-named foreign entry is never modified.
- `screenglow-app::icon`: the supplied icon renditions from `assets/icons/`, embedded with
  `include_bytes!` (window 256 px; Linux tray pixmaps 16–64 px; hicolor set 16–512 px). `build.rs`
  converts `assets/icons/screenglow.ico` into a `.res` file (`build/windows_icon.rs`, no resource
  compiler) linked only into `screenglow.exe` as icon group 1; the Windows tray loads it with
  `Icon::from_resource` and falls back to the embedded PNG in `screenglow-cli.exe`.
- `screenglow-app::launcher` (Linux): the user-local `applications/screenglow.desktop` and hicolor
  icons below `$XDG_DATA_HOME`, refreshed off the UI thread at each standard-profile window start
  (written only when different; `StartupWMClass` is the executable name, which X11 uses as
  `WM_CLASS`). `X-ScreenGlow-Launcher` marks ownership; `--remove-launcher` records
  `launcher-removed` in the state directory. Independent of `autostart`.
- `screenglow-app::instance`: `File::try_lock` on `instance-<profile key>.lock` in the runtime
  directory (or state directory). The key is the FNV-1a of the configuration path, lower-cased
  on Windows. Activation uses a Unix socket next to the lock, or a session-local named event
  with `AllowSetForegroundWindow` on Windows. `lib::hand_over` activates on a manual launch
  and exits quietly on login, tray and headless launches. The claim precedes logging, migration
  and device access.
- `lib::starts_lighting` applies the startup policy (`--start` wins; headless uses `--start`
  only). A login launch uses `with_active(false)`, starts minimized while waiting for a late
  tray host (`ksni` `assume_sni_available`) and then hides to the tray.

## Stage 2026-12-14: software updates

See [UPDATE_PROTOCOL.md](UPDATE_PROTOCOL.md), [RELEASE_PROCESS.md](RELEASE_PROCESS.md) and
[UPDATE_SYSTEM_REPORT.md](docs/development/UPDATE_SYSTEM_REPORT.md).

- `screenglow-update` is a library with no core dependency. It contains:
  - `manifest`: schema 1 with strict validation;
  - `signature`: Ed25519 through `ring`, with key IDs;
  - `trust`: `release-trust.json`, compiled in; currently no repository or key (fail closed);
  - `release`: channels, SemVer, no downgrade;
  - `github`: a `Provider` trait and the GitHub Releases provider (`ureq` with rustls and webpki roots,
    ETag cache, rate limits, official download URLs only);
  - `check`: find, download and stage;
  - `archive`: strict ZIP extraction and packaging;
  - `disk`: free space and writability;
  - `schedule`: backoff;
  - `transaction`: the updater, with a `System` trait so tests can inject faults.
  The `release-tool` feature adds `screenglow-release` (keygen, public-key, package, manifest,
  inspect, sign, verify).
- `screenglow-app::updates`:
  - the `UpdateService` worker thread (never on the GUI thread; checks 20 s after start and every
    12 h, with backoff);
  - `prepare` writes the transaction and copies the running executable (`/proc/self/exe` on Linux) to
    `state/updates/updater/`;
  - `PendingUpdate::launch` runs after `Driver::close` in the exit cleanup, so lamps are released before
    the updater waits for the instance lock;
  - `recover` (at start) and the internal `--apply-update`, `--update-confirm` and `--update-self-test`
    options. `run_main` dispatches them before the single-instance claim.
- `ConfigPaths::updates()` is `state/updates`; `update_cache()` is `cache/releases.json`.
- `Settings::updates` holds `UpdateSettings { auto_check: true, auto_install: false, channel: Stable }`.
  The configuration format is unchanged.
- The GUI and headless restarts confirm a transaction. A launch while `updater.lock` is held waits 10 s
  and then exits.

## Stage 2026-12-14: physical surface sampling

See [PHYSICAL_SAMPLING_CORRECTION_REPORT.md](docs/development/PHYSICAL_SAMPLING_CORRECTION_REPORT.md).

- `Settings::{sampling, black_bars}`: `SamplingModel::Physical` (default) treats the display as a
  light-emitting surface; `SamplingModel::Ambilight` is the reference prototype's content-oriented
  sampler. `black_bars` (default on) applies to Traditional Ambilight only. The projection model
  stays independent.
- `surface`: `SurfaceSampler` reduces the unmodified 128×72 frame to 64×36 exact area means (no crop,
  no content weights) plus row means and region colors over exact thirds and bands.
  `SurfaceGeometry` lays out the packed palette (regions, rows, cells) and maps indices back
  (`target`).
- `projection::bake_surface`: the Physical projection's per-point kernel, a window of `KERNEL_WIDTH`
  (a third of the width) × one band, centered at `u = 0.5 + p/3` and at the point's image row, with
  fractional cell coverage, plus `0.65·blur` rows and `0.35·blur` whole frame. The geometry terms are
  shared with `bake_physical` (`physical_terms`).
- `sampling::Crop::{Reference, Off, Stable}`: `sample_cropped` runs the traditional sampler with the
  reference crop (vectors), none, or the steady black-bar crop (more cropping after 15 agreeing
  analyzed frames, less at once, unlit frames keep the rectangle).
- Engine `Analysis` per source: the configured policy applied to the held frame. A policy change
  re-analyzes without capturing and rebakes once (`sampling` is in the plan signature). Content never
  rebakes. `EngineView::sampling` carries the traditional crop only.
- `PaletteInput::{physical, physical_enhanced}`; plans unpack surface rows and cells only when a
  lookup reads them; `ScreenReader` applies Color Vibrance to a physical kernel as a whole with its
  own accent statistics. `RegionAccent::count` is a weight (`f64`).
- `SamplingMap::from_surface_taps` gives exact per-pixel weights of physical lookups for the Sampling
  Visualization and the tests.

## Workspace

```text
crates/
  screenglow-core      portable: model, config, geometry, sampling, projection, spatial,
                       masks, routing, compositor, events, audio, protocol, scenario, engine
  screenglow-devices   driver contract and registry, latest-state scheduler, SurpLife driver
  screenglow-platform  Linux backends: X11 capture, PipeWire monitor, procfs metrics
  screenglow-app       the `screenglow` binary: bootstrap, CLI, egui room editor
```

Dependency direction: `core ← devices ← app`, `core ← platform ← app`. The core has no
platform, async or GUI dependencies (serde, serde_json, thiserror, tracing only) and is
fully testable without a display, audio device or Bluetooth adapter.

| Library | Why |
| --- | --- |
| `eframe`/`egui` 0.38 (glow, x11) | Immediate-mode UI with a custom painter for the room plan, cross-platform (Windows later), small runtime, loads X11/GL dynamically so no dev headers are needed; repaints only on input or engine notification |
| `x11rb` 0.13 (randr, render) | Pure-Rust X protocol: RandR discovery and server-side XRender downscale without Xlib or a C helper; same version winit already uses |
| `zbus` 6 (tokio) | Pure-Rust D-Bus for a minimal BlueZ adapter that reproduces Bleak's exact calls (AcquireWrite MTU, StartNotify, `type=command` writes); libdbus headers are not installed and btleplug does not expose MTU acquisition |
| `tokio` (current-thread) | One runtime, one worker thread, one task per device |
| `rustix` | Safe non-blocking pipes, SIGTERM and procfs parameters for the PipeWire subprocesses and metrics |
| `serde`/`serde_json`, `thiserror`, `anyhow` | Configuration and vectors, library errors, application errors |
| `tracing`/`tracing-subscriber` | Structured metrics and diagnostics (no logging in hot loops) |
| `signal-hook` | Orderly shutdown on SIGINT/SIGTERM |

`unsafe` is denied workspace-wide; the only exception is the allocation-counting allocator in
the core benchmark binary, which forwards to `System`.

## Threads and data flow

```text
UI thread (egui)                 engine thread                      device thread (tokio)
  Settings (owned, edited) ──►  latest-state slot ──► Engine ──► DriverHandle::publish ──► one task/device
  Presence (visible, tab, drag)►  latest-state slot     │          (one frame slot per device)
  Commands (bounded 64) ──────►  queue                  │                      │
  ◄── EngineView (Arc snapshot) + request_repaint ──────┘◄── statuses ─────────┘
```

- **UI** owns the editable `Settings`; every change sends an `Arc<Settings>` snapshot to a
  latest-state slot (a 60 Hz drag never queues stale copies) and schedules a 350 ms
  debounced atomic save. It reports `Presence` (window visible, audio tab visible,
  dragging) and reads the engine's `EngineView` (outputs, active display, link statuses,
  capacities, audio meter/sink/status, preview colors, metrics). The engine requests a
  repaint only when the view changes; an idle editor repaints about once per 2 s.
- **Engine** (`core::engine::Engine`, hosted by `runner::EngineHandle`) sleeps on a condvar
  until the earliest deadline or a message. With nothing due (stopped, hidden) it blocks
  without a timeout.
- **Devices** (`devices::Scheduler`): one thread with a current-thread Tokio runtime per hardware driver, one
  task per device on it, and a coordinator thread for searches.

## Independent update rates

| Activity | Rate | Runs only when |
| --- | --- | --- |
| Screen capture | `capture_rate` (default 30 Hz) | running, base = Screen, a consumer exists, the active display is in the room |
| Color sampling | on changed capture only | the reduced frame differs from the previous one |
| Directional field | `field_rate` (default 30 Hz) | Virtual, cells exist, a new palette arrived |
| Audio analysis | every 16 ms, ≤ 10 blocks per read | running, audio effects on, base ≠ Events, route not Disabled |
| Composition | `composition_rate` (default 30 Hz) | screen capture active, or something is dirty or time-varying (pulse, audio, decorative, smoothing) |
| Device updates | per-device cap (`device_rate` or `update_rate`, default 20 Hz) | frame changed; identical payloads are skipped |
| Link status / follow cursor | 150 ms | running or window visible |
| Editor preview | ≤ 15 Hz | window visible and Room Light Preview on |
| Metrics | 2 s | running or window visible |

Deadlines advance with `max(previous + period, now + period / 2)`: missed slots are never
replayed. A settled static scene schedules no composition at all.

## Coordinate system and layouts (`geometry`)

X across the plan, Y depth of the plan, Z height above the floor. The editor is a top view;
dragging changes X/Y only and Z has its own control.


Origin at the upper-left of the floor plan; X right, Y down in the plan, Z up; one room unit.
A screen has an XYZ center, width, aspect and horizontal rotation; right = `(cos a, sin a)`,
forward = `(-sin a, cos a)`, clockwise positive. Layout generators produce ordered local
points that are pitched about local Y, rotated, then translated:
`(X + q·cos a − y·sin a, Y + q·sin a + y·cos a, Z + h)` with `q = x cos b − z sin b`,
`h = x sin b + z cos b`. The index of a point is its hardware index; reverse order reverses the
sequence, not the coordinates. A physical device uses its native point count; matrix and custom
layouts are resampled along the ordered XYZ sequence (`device_zones`). Single-color hardware
gets one color; it is never presented as addressable.

## Spatial Baking (`projection`, `spatial`, `masks`)

`SpatialPlan::new` precomputes, per physical point:

- a **Direct** lookup (`Sample`: weighted palette taps plus a distance gain): up to 7 region taps for
  Traditional Ambilight and the cone model, or a continuous physical kernel (about 116 cell, row and
  whole-frame taps) for Physical sampling with the Physical projection;
- in Virtual mode, a **directional** lookup: up to 4 bilinear taps into a dense list of the
  azimuth/elevation grid cells (16×8 … 128×64) that some receiver actually references; each
  cell itself is a baked Direct lookup of a virtual point at 1.5 display widths;
- up to four **local emitter influences** (nearest/second-nearest emitter pixel, blend
  fraction, radius/falloff weight), selected by bounding-sphere rejection and ranked by weight;
- the **Spatial Audio** radial gain;
- geometric **masks** (Top/Bottom/Left/Right/Front/Back) from world coordinates and the
  active display's axes.

Emitters keep only the pixels some receiver reads, unless the preview is visible. Rendering is
then: unpack the palette once per new capture (into a reused buffer), refresh the field when
due, evaluate referenced emitter pixels, and for each point read taps, apply HSV
saturation/brightness/attenuation, blend influences. Steady-state frames allocate nothing.

`SpatialCache` keeps up to 12 plans keyed by display, band count, preview visibility and base
source. Its signature contains every geometric input (mode, field width, spread, attenuation,
spatial-audio flag, room size, screens, relevant light geometry, native counts); brightness,
colors, intensity, audio and effects never invalidate it. While dragging, a bake is reused for
100 ms (rebake ≤ 10 Hz). The 50-device/32-emitter/128×64 stress bake takes about 5 ms, so
baking stays synchronous (no background bake was needed).

## Composition (`compositor`) and events (`events`)

Per frame and device: base (spatial or static) → smoothing (`1 − exp(−Δt/τ)`, snap below
0.25) → audio gain (hue-preserving `boost`, route target and mask, Spatial Audio weights) →
decorative tint → notification pulse (masked smoothstep tint) → manual override. The
smoothing state stores the unmodulated base, so an ended effect reveals the newest base.
`LampFeedback` keeps one pulse per recipient (device or emitter); equal/lower priority pulses
coalesce during the pulse plus 0.2 s; duration is at least two device update intervals;
disconnects drop pulses; events expire after 2 s and are only delivered to connected,
powered devices and planned emitters. Effects never reach a transport directly.

## Hardware drivers (`devices::api`, `devices::registry`)

A `DeviceDriver` knows one hardware protocol and opens `DeviceConnection`s; the scheduler works only
through these traits. `DeviceId` names the driver, the transport and an address, so several protocols
can share a transport. Selection is an exact lookup in the `DriverRegistry`, whose content is listed in
one place, `builtin_drivers`. An unknown driver or an identity the driver refuses is shown as a failure
and not retried. The engine publishes frames for every driver alike, except for imported identities the
user has not confirmed yet.

- **Stored identity.** SurpLife lights are stored as version 0.1.0 wrote them. Other drivers are part of
  the transport name (`wall-panel/udp`), which 0.1.0 keeps and never operates, so going back to it is safe.
- **Endpoint.** The driver turns an identity into a canonical `Endpoint`. Different spellings and drivers
  that name the same hardware share one endpoint, and one endpoint has one owner.
- **Point counts.** The stored layout has 1 to 256 points. A count the hardware confirms decides the length
  of its frames, up or down, and never changes the layout. Lights that could not be saved are not added.

[docs/HARDWARE_DRIVER_DEVELOPMENT.md](docs/HARDWARE_DRIVER_DEVELOPMENT.md) specifies the contract.
`devices/tests/memory_driver` is a second implementation that shares nothing with SurpLife.

## Device scheduling (`devices::scheduler`)

- `publish(map)` replaces the whole device set under one short lock. Each device has one
  slot (newest frame + rate + pending timestamp); replacing a pending frame increments its
  coalesced counter. Power is a separate revisioned slot: the newest desired state replaces
  an unsent one but never interrupts one in flight. The wish ("off") lasts and holds frames back; the
  command is first sent within 8 s or never. If its answer is lost, the state the device reports on the next
  connection decides; it is sent again only within that time and only if repeating it is harmless.
- Every driver moves to a thread of its own when the scheduler starts. All of its code, including its
  destructor, runs there (`scheduler::lane`). A driver that blocks stops its own devices only. The
  interface, the engine and `Scheduler::close` exchange data with it through `scheduler::state` and never
  run driver code.
- On each thread a manager reconciles one task per published device. It wakes on `Notify` (publish, power,
  task end) with a 1 s fallback.
- Hardware in use is a reservation in the shared state, keyed by endpoint. Only the driver's confirmation
  removes it, so it outlives a panicked task and a blocked thread. If a release fails, the driver is asked
  again after 1 s, doubling to 60 s.
- A device task connects (retry 0.6 s doubling to 5 s; a session that was initialized and lasted 3 s starts
  the pauses over), initializes the connection, then loops:
  carry out power commands; offer the newest frame when its colors changed (or the hardware asks for a
  refresh) and the rate gate allows; set `next_offer = max(start + 1/rate, finish)`. It sleeps on
  its `Notify`, the rate or refresh deadline or link loss — no polling. A deferred frame is offered
  again after 2 ms doubling to 250 ms, a rejected one only when something changed.
- Drivers stop independently. Each has 30 s for its devices, 5 s for blocking calls and 5 s for the rest;
  `close` returns within 40 s. What was not confirmed is taken from the reservations, logged, and ends with
  the process.
- The coordinator (`scheduler::discovery`) lets one driver after another search, each for at most 10 s.
- The SurpLife driver skips identical payloads and wakes a confirmed-off lamp before a multi-point
  picture.
- Writes count host-side completion only.

## SurpLife protocol (`core::protocol`, `devices::surplife`)

`00 seq 80 00 00 len len+1 kind payload`, sequence incremented before each write and wrapped.
State query `0A 81 8A 8B 96`; power `0B 71 23 0F A3` / `71 24 0F A4`; single color
`3B A1 hue/2 S% max(1,V%)` + 8 zero bytes; segmented picture `E1 03 01 14 00 00 n` +
`A1 hh hl V%` per point with `(hue<<7)|S%` big-endian (18 points = 87 bytes in one write).
Notifications: 8-byte wrapper + JSON `{"payload": hex}`; `EA 81`, byte 6 power, capability
record gives native points (1–61). Rounding is ties-to-even throughout. The link ensures a
21-byte capacity at open (MTU property or AcquireWrite) and never fragments.

## Platform boundaries (`core::engine::backend`)

`DisplayBackend` (outputs, reduced 128×72 capture, cursor), `AudioMonitor` (playback
loopback of the default output with route-aware recording and a generation counter) and
`DeviceOutput` (publish, set_power, statuses). Linux implements them in
`screenglow-platform` (X11, PipeWire) and `screenglow-devices` (hardware drivers). The X11 backend
composites the output into a private pixmap on the server and reads back only that pixmap.
The PipeWire backend uses the same `pw-metadata`/`pw-record` subprocesses as the reference
because libpipewire headers are unavailable here; a native binding can replace it behind the
same trait.

## macOS (`platform::macos`, `surplife::corebluetooth`, `app::macos`)

The design, the differences to the other systems and the state of testing are in [docs/MACOS.md](docs/MACOS.md).

- `platform::macos::stream` opens one ScreenCaptureKit stream for a display, a window or the playback audio. Opening
  blocks and runs on a thread of its own; samples arrive on a dispatch queue and leave only the newest frame, or
  the last two seconds of sound levels. `platform::reduce` averages pictures and levels and is tested everywhere.
- `surplife::corebluetooth` keeps every CoreBluetooth object on one serial dispatch queue. The asynchronous side sends
  closures there and receives plain data. `release` succeeds only after the system reports the peripheral as
  disconnected, or Bluetooth is off.
- `app::macos::Dock` removes the Dock icon while the window is hidden and shows the window when the application is
  opened again. `ScreenGlowApp::shutdown` runs its cleanup directly, because **Quit** ends the process without
  returning from the event loop.

## Windows preparation

The engine, baking, composition, events, protocol, scheduler and configuration are portable.
A Windows port adds: a `DisplayBackend` (DXGI desktop duplication or Windows.Graphics.Capture
with GPU downscale), an `AudioMonitor` (WASAPI loopback of the default render endpoint), a
`Gatt` variant over WinRT GATT, and the `%LOCALAPPDATA%\ScreenGlow` root (selected by `ConfigPaths`).
eframe already runs on Windows. Nothing in `screenglow-core` needs to change.

## Room displays and window sources

Format 3 separates each room display's stable identity, geometry and optional image binding. The renderer keys the spatial plan by display ID and palette topology. Capture providers are keyed by actual image input. Direct uses the selected display. Optional Virtual blending reuses identical sources, samples distinct monitor/pattern sources as needed, and averages up to four display contributions before the shared compositor. The selected display provides display-relative masks. Details are in [virtual display architecture](docs/development/VIRTUAL_DISPLAY_REPORT.md) and [configuration migration](docs/development/CONFIGURATION_V3.md).

The selected display can consume a normalized foreground or pinned window. X11 uses XComposite/XRender. Windows uses Graphics Capture and the same reduced staging path as DXGI. Studio calibration and native SGLP continue to gate capture independently. See [window capture](docs/development/WINDOW_CAPTURE_REPORT.md) for lifecycle and acceptance boundaries.

## The canvas and the settings window

The main window shows only the room (`room`) and the controls drawn into it (`canvas_ui`). Everything else is a
page of the settings window (`settings_window`, with `inspector`, `settings_ui`, `integration_ui`, `events_ui`,
`calibration_ui`, `updates_ui`).

- `neon`: glows as ordinary textured triangles with additive colors (premultiplied, alpha zero). One radial
  falloff texture serves round and linear glows; each glowing text gets a blurred copy of its glyphs, cached by
  text, size and scale. There are no custom shaders, so it works wherever the rest of the interface does.
- `atmosphere`: `LightField` reduces the previewed colors of each light to a few emitters and the active display to
  three, and evaluates them at the vertices of a floor mesh and along the walls. It is an illustration. The
  exact mapping stays in `room::draw_mapping`.
- `theme::mood` gives every mode its color, starting from the two accents. Transitions are `egui` animations;
  the mode, the engine command and the settings change at the click, not at the end of an animation.
- `ScreenGlowApp::tick` runs in every pass of the event loop, `draw` only paints. `draw` asks for a frame every
  40 ms while the canvas is visible (`canvas_visible`: not hidden in the tray, minimized or reported as covered).
  Otherwise it asks for none. The engine and the scheduler run on their own threads and never wait for a frame;
  `Presence` tells the engine which previews somebody can see.
- The settings window is an immediate `egui` viewport: a native window that is drawn during the pass of the main
  window. It exists while `SettingsWindow::is_open` and the main window is not hidden in the tray, and returns
  afterwards on the same page. A minimized main window keeps hosting it without drawing the canvas. A dialog
  belongs to the window it was opened in.
- `Settings::controls_expanded` and `inspector_visible` belonged to the panels of v0.1.0. They are no longer used
  but still read and written, so that v0.1.0 finds its layout again.

## Automatic power (`screenglow-app::power_sync`)

`Settings::power` (`PowerSettings { on_at_start, off_at_exit, follow_lighting }`) holds the user's consent to
three kinds of automatic power requests. All are false by default and the object is stored only when one is true,
so untouched profiles do not change. v0.1.0 ignores the object and drops it when it saves.

Automatic requests use `Command::SetAllPower`, `Command::SetPower` and `DeviceOutput::set_power` like requests by
hand. The driver contract and the scheduler know nothing about them. They apply to the physical lights placed in
the room: never to emulated, virtual, merely found or unconfirmed imported ones.

**Precedence: the latest request decides**, automatic or not.

| Event | Lamps | Remembered "off" (`AppState::powered_off`) |
| --- | --- | --- |
| start with `on_at_start`, or with `follow_lighting` if the lighting starts too | all on | cleared |
| lighting started, `follow_lighting` | all on | cleared |
| lighting stopped, `follow_lighting` | all off | unchanged: the next start does not hold these lamps back |
| exit, `off_at_exit` | all off | unchanged |
| a light or all lights switched by hand | as asked | set or cleared, as in v0.1.0 |
| option disabled | nothing is sent | obeyed, as in v0.1.0 |

- Only a change of the lighting counts: a second "start" while it runs sends nothing. It does not matter whether
  the change comes from the canvas, the tray, a Glow Event test or the startup preference.
- A request not delivered within 8 seconds is dropped by the scheduler. Only the one at start is made again
  (`StartupPower`): for two minutes while the lighting is stopped, then whenever the lamp gets connected. A
  delivered request is never repeated, whatever its outcome. Any later power request for the lamp replaces it.
- A lamp that was unreachable when the lighting started is not asked again. Once it connects, frames reach it, and
  a driver whose hardware needs waking does so, as without the option.
- After an automatic "off", a light stays dark until it is switched on. If the user disables `follow_lighting`
  while the lighting is stopped, starting it does not switch the lights on again in this session.
- Exit (`ExitPower`): "off" is requested before the engine releases the lamps, so it uses the open connections.
  After the engine ended, ScreenGlow waits until every lamp has an outcome, at most 8 seconds, and then calls
  `Scheduler::close` with its own limits (30 s + 2 × 5 s). The outcome goes to the log; only a state the lamp
  reported counts as done.
- Hiding in the tray and minimizing are not an exit. "Update & Restart" is not one either: it neither switches off
  nor, in the new process (`--update-confirm`), on. An update installed on quit is an exit.
- `--headless` ignores these options like the other startup preferences.
