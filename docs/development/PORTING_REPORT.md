# Porting report: ScreenGlow Python → Rust

See [the independent audit](AUDIT_REPORT.md) for post-port verification and stabilization fixes.

Reference: `/home/lexx/workspace/tests/ScreenGlow` (unchanged; run only with
`PYTHONDONTWRITEBYTECODE=1`). Target: this workspace. The reference is used as an executable
specification: its 53 golden vectors are checked by `crates/screenglow-core/tests/parity.rs`,
and every reference unit test has a Rust counterpart with the same name.

## Verification performed

| Command | Result |
| --- | --- |
| `cargo fmt --check` | clean |
| `cargo clippy --workspace --all-targets` (pedantic + workspace lints) | 0 warnings |
| `cargo test --workspace` | 82 passed, 0 failed (+1 ignored live BlueZ read-only test, run manually: passed) |
| `cargo build --release` | `target/release/screenglow`, 11 MiB |
| `tools/check-reference-vectors.sh` | reference generator `--check` passes; fixture SHA-256 identical |
| Reference `unittest discover` (read-only) | 22 passed |
| Mutation check | perturbing one projection constant by 1e-7 fails the parity suite |
| `numeric::hypot` vs CPython `math.hypot` | 200 000 random 2D/3D vectors, 0 bit mismatches |
| X11 capture vs reference `capture.so` | byte-identical frame on a static output |
| RandR discovery vs `xrandr --current` | identical names, geometry, mode, refresh |
| Live PipeWire monitor (read-only, 5 s) | default sink detected, 98 blocks/s, levels plausible |
| Live BlueZ `GetManagedObjects` (read-only) | parsed: 1 powered adapter, 1 known device |
| Headless engine on the live X11 session, emulated devices | 30 FPS capture, links connected, 0.6% CPU, 6.3 MiB |
| GUI on a private Xvfb display driven by XTest | tabs, selection, drag, live rebake, atomic save, clean exit |

Nothing touched a real lamp, scanned for Bluetooth devices, or changed display, audio or
Bluetooth settings. All smoke tests used `--config-root` in a scratch directory with emulated
devices and `--no-bluetooth`, because the default path would import the user's real
`room.json`.

## API mapping

| Python | Rust |
| --- | --- |
| `lighting.Settings/Room/Screen/Light`, `DeviceIdentifier` | `core::model::{Settings, Room, Screen, Light, DeviceId, Transport}`; string sets as enums (`LightingMode`, `BaseSource`, `DisplayMode`, `Shape`, `ZoneAxis`, `EmitterSource`) |
| `Light.local_pixels`, `Light.zones`, plan resampling | `core::geometry::{local_pixels, zones, default_zones, device_zones}` |
| `lighting.sample_rgb`, `ColorBand`, `LightingData`, `spatial.palette` | `core::sampling::{Sampler, sample_rgb, ColorBand, LightingData::palette[_into]}` |
| `lighting.adjust`, `mix`, `resample_picture`, `hex_rgb`, `colorsys` | `core::color::{adjust, mix, resample, parse_hex, rgb_to_hsv, hsv_to_rgb}` |
| `math.hypot/dist`, `sum`, `round`, `%` | `core::numeric::{hypot, dist, py_sum, round_half_even, py_mod}` (bit-exact ports) |
| `spatial.bake_projection`, `sphere_taps`, `Sample` | `core::projection::{bake_projection, sphere_taps, Sample, Tap}` |
| `spatial.SpatialPlan`, `BakedDevice`, `SpatialCache` | `core::spatial::{SpatialPlan, BakedDevice, BakedEmitter, SpatialCache, PlanKey}` |
| `spatial.point_masks`, `pixel_indices` | `core::masks::{point_masks, pixel_indices, MaskSpec, Selection}` |
| `compositor.split_route`, `targets` | `core::routing::{Route, Target}` |
| `compositor.Compositor`, `GlowEvent` | `core::compositor::Compositor`, `core::events::GlowEvent` |
| `feedback.Pulse`, `LampFeedback` | `core::events::{Pulse, LampFeedback, PulseRequest, Recipient}` |
| `audio.AudioEngine`, `AudioBlock`, `boost`; PCM RMS/peak | `core::audio::{AudioEngine, AudioBlock::from_s16le, boost}` |
| `lighting.load/save/config_path` | `core::config::{load, read, save, parse, encode, ConfigPaths}` |
| `driver.SurpLifeLink` payload/notification code | `core::protocol::*` (pure) + `devices::link::SurpLifeLink` (session) |
| `driver.SurpLifeDriver` (`publish`, `set_power`, `statuses`, `run`, `stream`, `send_latest`) | `devices::{Driver, DriverHandle}`; `manage`, `stream`, `send_latest` in `driver.rs` |
| `driver.scan`, `cached_bluez_device`, Bleak client calls | `devices::bluez` (zbus) |
| `capture.discover`, `X11Capture`, `ScreenSource`, `x11.c` | `platform::linux::X11Display` (RandR + XRender via x11rb), engine `ScreenSource` |
| `audio_linux.PipeWireMonitor`, `default_sink_events` | `platform::linux::{PipeWireMonitor, default_sink_events}` |
| `ui.App` scheduling (`tick`, `render_lighting`, `capture_lighting`, `update_audio`, `sync_audio`, `audio_consumed`, `update_bluetooth`, `emit_event`, `follow_cursor`, `update_preview`, `spatial_plan`, `update_metrics`) | `core::engine::Engine` (same names where possible) + `runner::EngineHandle` |
| `ui.App` widgets, dialogs, room canvas, `__init__` seeding | `app::{app, room, bootstrap}` |
| `bench_ble.py` (scan/hardware cadence tool) | not ported as a CLI; the scheduler benchmark uses emulated devices; hardware cadence is pending |
| `tools/benchmark.py` | `cargo bench -p screenglow-core` |
| `porting/generate.py` | consumed via `tests/fixtures/vectors.json` and `tools/check-reference-vectors.sh` |

## Test mapping

| Reference test | Rust test |
| --- | --- |
| `test_audio.AudioTests.test_onset_rises_smoothly_and_steady_audio_settles` | `core::audio::tests::test_onset_rises_smoothly_and_steady_audio_settles` |
| `…test_short_peak_and_refractory_period` | `core::audio::tests::test_short_peak_and_refractory_period` |
| `…test_startup_on_steady_sound_has_no_flash` | `core::audio::tests::test_startup_on_steady_sound_has_no_flash` |
| `…test_gain_preserves_color_and_black` | `core::audio::tests::test_gain_preserves_color_and_black` |
| `test_audio_linux…test_only_effective_default_sink_changes_are_used` | `platform::linux::pipewire::tests::test_only_effective_default_sink_changes_are_used` |
| `…test_reset_all_default_metadata_clears_sink` | `platform::linux::pipewire::tests::test_reset_all_default_metadata_clears_sink` |
| `test_driver_mailbox…test_slow_device_coalesces_frames_and_does_not_block_others` | `devices/tests/scheduler.rs::test_slow_device_coalesces_frames_and_does_not_block_others` |
| `test_feedback…test_only_two_native_points_change_in_the_encoded_frame` | `core/tests/reference_tests.rs::test_only_two_native_points_change_in_the_encoded_frame` |
| `…test_pulse_starts_and_ends_at_zero` | `core::events::tests::test_pulse_starts_and_ends_at_zero` |
| `…test_connection_events_and_cooldown` | `core::events::tests::test_connection_events_and_cooldown` |
| `test_spatial…test_xyz_generators_and_hardware_resolution` | `core::geometry::tests::…` and `reference_tests.rs::…` (plan part) |
| `…test_directional_wrap_and_poles` | `core::projection::tests::test_directional_wrap_and_poles` |
| `…test_direct_omits_virtual_work_and_events_omit_projections` | `reference_tests.rs::test_direct_omits_virtual_work_and_events_omit_projections` |
| `…test_local_emitters_preserve_distance_and_skip_unused_points` | `reference_tests.rs::…` |
| `…test_cache_survives_color_and_uses_separate_display_bakes` | `reference_tests.rs::…` |
| `…test_event_can_light_a_physical_point_via_a_virtual_emitter` | `reference_tests.rs::…` |
| `…test_event_and_audio_use_geometry_and_restore_latest_base` | `reference_tests.rs::…` |
| `test_zones…test_vertical_zones_and_reverse_order` | `reference_tests.rs::test_vertical_zones_and_reverse_order` |
| `…test_horizontal_zones_use_room_coordinates` | `core::geometry::tests::test_horizontal_zones_use_room_coordinates` |
| `…test_persistent_configuration_and_legacy_default` | `reference_tests.rs::test_persistent_configuration_and_legacy_default` |
| `…test_segment_packet_addresses_18_points_in_order` | `core::protocol::tests::…` |
| `…test_two_logical_zones_expand_to_native_point_count` | `core::protocol::tests::…` |

Golden vectors (`tests/parity.rs`): layouts (11), sampler (1), sphere taps (5), spatial render
Direct / Virtual / Virtual events-only with full bake comparison: zones, sphere and direct taps,
local influences, audio gains, masks, retained emitter pixels, cells, frames (3), masks (9),
routes (5), compositor sequence (1), boost (3), audio engine checkpoints (1), glow events (1),
cache invalidation (1), legacy config migration (1), GATT writes (8, byte-exact), notifications (3).

Rust-only tests: engine scheduling (11: events-only without capture/audio, static dedupe and
no idle cadence, change-only re-analysis, hidden preview, audio-output switch confirmation on
geometric Top points, follow-cursor delay, Top mask needs addressable points, power gating,
Stop release, runner latest-settings, no busy loop without a capturable display), scheduler
(7 more: 87-byte wire frame, rate cap + coalescing + dedupe, power confirmation and gating,
wake-before-picture, reconnect with fresh sequence and latest frame only, unaddressable
rejection, release), config import/versioning, X11 pixel conversion, PCM alignment, CLI,
bootstrap seeding, dialog validation.

## Deliberate differences

| Difference | Reason |
| --- | --- |
| Rust config at `screenglow-rs/config.json` with `format_version`; Python `room.json` imported read-only | coexistence without overwriting; explicit versioning |
| Unreadable Rust config is moved to `config.json.invalid`; Python silently overwrote a broken file with defaults on next save | data-loss defect in the reference |
| Unknown JSON keys and a missing `room` are tolerated (Python fell back to defaults) | lenient import; nothing is lost from the source file because it is never written |
| Unknown enum strings map to the value whose behavior the reference applies (any shape → Linear Strip, any mode → Direct); an unknown base source maps to Screen instead of the reference's accidental black mode | typed model; only hand-edited files can contain such values; normalized on save of the Rust copy |
| Invalid hex colors are ignored (manual override) or black (static/emitter) instead of raising inside a GTK callback | no panics on configuration input |
| Published channels are clamped to 0–255 | Python raised in `bytes()` when a hand-edited brightness > 1 produced channels > 255 |
| Rate 0, zero-size screens and similar degenerate values do not divide by zero | Python raised `ZeroDivisionError` |
| `sphere_taps` wraps an azimuth just below zero into its own row | **reference defect**: `azimuth % τ` rounds to τ, so `x == width` and the taps land one grid row too high (reference returns cells 80/96 for `(-1e-17, 0.3)` instead of 64/80). Test: `tiny_negative_azimuth_wraps_within_the_row`. No golden vector changes |
| `pixels:` lists accept ASCII digits only; Python `isdecimal` also accepted other Unicode digits; `float()` accepted underscores | rust-port guidance: exotic inputs documented, not shimmed |
| Display discovery queries RandR directly instead of parsing `xrandr` text | same fields, no subprocess |
| X11 capture uses x11rb instead of the `x11.c` helper | identical server-side XRender pipeline in pure Rust; byte-identical output verified; no C helper retained |
| The engine runs on its own thread; the UI is decoupled | works while minimized; egui only repaints on demand |
| A settled static scene schedules no compositions; without a capture source, Screen mode schedules none either | fewer wakeups; the reference ran `render_lighting` every 16 ms and returned early |
| The device scheduler is event-driven (Notify + rate deadline) instead of 20 ms polling | same latest-state semantics, no idle polling |
| A connection cancelled mid-`Connect` explicitly calls `Device1.Disconnect` | Bleak did the equivalent internally |
| BlueZ `le-connection-abort-by-local` is retried by the outer 0.6–5 s loop, not inside connect | simpler; same eventual behavior |
| Emulated devices (`transport: "sim"`) and scenarios are new | simulation mode and the product's scenario concept; both are plain configuration of the shared engine |
| `--headless` mode is new | measurements and smoke tests without a window |

## Preserved quirks (keep them)

- `math.hypot`/`math.dist` (compensated `vector_norm`) and Python 3.12 Neumaier `sum()` are
  reproduced bit-for-bit; they decide nearest-pixel ties and strict radius tests.
- Ties-to-even rounding in quantization and HSV encoding; black single-color value is 1.
- The legacy `static` flag overrides `base_source`.
- Preview Event also requires Lamp Confirmations to be enabled.
- A Top mask on a single-point device is skipped for events; the Top fallback for layouts
  without masks keeps the first point.
- Capacities only grow during a session; stored power requests are re-applied after reconnect.
- Stop does not power lamps off; the last color stays.
- If BlueZ already has the device connected (e.g. by another local app), the link reuses it and
  disconnects it on Stop, like Bleak. A different central (phone) keeps the lamp from
  advertising, and ScreenGlow waits instead of forcing it off.

## Reviewer checklist

**Functional parity.** Run `cargo test --workspace` and `tools/check-reference-vectors.sh`.
`parity.rs` compares complete bakes, not just frames.

**Idiomatic Rust.** Typed model with enums and newtypes (`LightId`, `DeviceId`, `Transport`);
no bool parameters in shared signatures (options structs); `thiserror` for library errors,
`anyhow` in the binary; workspace lints (pedantic + BeautifulRust subset) with reasons on
every `expect`. `unsafe` is denied; the only opt-out is the bench-only counting allocator.

**Ownership and resources.** RAII everywhere: `X11Display` frees pictures and pixmap;
`PipeWireMonitor` terminates both subprocesses (SIGTERM, then SIGKILL after 250 ms) on
`stop()`/`Drop`; `Driver::close` (or `Drop`) cancels every task and awaits each disconnect;
`EngineHandle::shutdown` (or `Drop`) stops audio and capture. Shutdown order: save → engine →
driver. Drops that wait are documented safety nets; explicit close methods exist.

**Async correctness and races.** No lock is held across `.await`; locks are short and
contain no callbacks; wakers are notified after the lock is released. Cancellation races the
whole session future and then awaits the disconnect, so a replacement task never overlaps a
closing link (`closing` set in `manage`). The BlueZ notification forwarder never awaits
(it drops on a full buffer) so the per-link D-Bus reader cannot stall. `Notify` permits
prevent lost wakeups between a mailbox snapshot and the wait.

**Blocking operations.** The engine thread blocks only on its condvar, X11 replies
(sub-millisecond) and subprocess teardown (≤ 250 ms, on audio stop). The device runtime never
blocks: pipes, D-Bus and timers are async. The UI thread never waits on the engine
(latest-state slots) except at exit.

**Memory and allocations.** Steady-state spatial render + composition: 0 allocations. One
capture readback allocation per X11 frame (x11rb reply; the reference allocated an XImage too).
The cache keeps ≤ 12 plans; the engine command queue is bounded (64); notifications are
bounded (32); PipeWire reads analyze ≤ 10 blocks; partial metadata lines are capped at 64 KiB.

**Spatial baking.** `spatial.rs` (`SpatialPlan::new`, `bake_device`, `LocalField`,
`Baker::directional/cell_slot`); checked against the reference bakes in `parity.rs`.
Invalidation: `SpatialCache::invalidate_if_changed` (reference vector `cache.invalidation`).

**BLE packets.** `core::protocol` is byte-exact on all reference GATT vectors and the 87-byte
picture is also asserted on the emulated wire (`eighteen_point_picture_is_one_87_byte_write`).

**Frame coalescing.** `DriverHandle::publish` (one slot per device, coalesced counter) and
`send_latest` (rate gate, payload dedupe, pending cleared only when delivered). See the
scheduler tests and `PERFORMANCE.md`.

**Error recovery.** Connection retries 0.6 s → 5 s; link loss detected through the
`Connected` property; write timeout 2 s, state 1.2 s, MTU 4 s, notify 4 s, connect 9 s,
disconnect 10 s. PipeWire recorder retried after 1 s; audio errors stop audio and are shown.
Capture errors are shown in the status line and retried at the capture rate.

**Performance regressions.** None found: every measured figure is faster or smaller than the
reference (see `PERFORMANCE.md`). The GUI on the hardware GL desktop is not yet measured.

## Self-review (rust-review skill)

Findings and outcomes:
1. *Must fix*: the BlueZ notification forwarder awaited a full channel and could stall the
   link's D-Bus reader. **Fixed** (`try_send`).
2. *Must fix*: byte slicing of D-Bus address strings could panic on non-ASCII text.
   **Fixed** (char-based suffix, regression test, `clippy::string_slice` enabled).
3. *Should fix*: compositor indexed colors by mask indices without a bound check. **Fixed** (`get_mut`).
4. *Should fix*: unbounded partial-line buffer for `pw-metadata`. **Fixed** (64 KiB cap).
5. *Consider*: wakers notified under the driver lock. **Fixed** (notify after unlock).
6. *Consider*: drops that join or wait. **Kept and documented** (explicit close methods exist).
7. *Consider*: string-typed backend errors (`BackendError`, `LinkError::Transport`). Kept;
   display-only today.
8. *Consider*: very large layout counts from hand-edited JSON are not clamped (same as reference).
Also fixed during review: `parse_hex` accepted a leading `+` (Python rejects it).

## Pending hardware verification

Not performed, by instruction, because they would change the lighting of the room or the
user's system state:

- LunaLight/SurpLife: known-address connection through BlueZ, `ServicesResolved`, MTU property
  and `AcquireWrite`, 18-point capability notification, 87-byte picture on the real lamp
  (visible tip orientation), power on/off confirmation, 20 Hz cadence, link loss and reconnect,
  Stop release, Disconnect timing.
- BlueZ discovery scan (`SetDiscoveryFilter`/`StartDiscovery`) and exact-address scanning.
- An actual default-output switch while audio effects run (sink change, envelope reset,
  confirmation pulse) and the disabled-route path on a real sink.
- GUI resource use on the real GPU desktop; multi-monitor follow-cursor on the live session
  (logic covered by tests; RandR geometry verified).

## Known limitations

- X11 only (as the reference); no Wayland capture.
- PipeWire through `pw-metadata`/`pw-record` subprocesses; GNOME may show its capture
  indicator while the playback loopback is active.
- No network Event API, external integrations, Windows backend or 3D editor (out of scope).
- The editor is a plan view (Z, pitch, aspect and custom XYZ are numeric fields).
