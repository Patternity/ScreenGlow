# Independent Rust stabilization audit

See [Linux hardware verification](HARDWARE_VERIFICATION.md) for the physical LunaLight session and desktop measurements.

Audit date: 2026-12-12. Host Rust compiler: 1.97.1, x86_64 Linux. The original workspace declared Rust 1.88. The stabilized workspace advertises the locked dependency floor of Rust 1.95; the build was executed with 1.97.1. The Python checkout and live device settings were used read-only. The Python fixture and Rust copy are byte-identical (SHA-256 `3764efcb15a5027d64dd9e91bff8b8e080ebaf0cbbfe06745a01033ce2a9212a`).

## Baseline and claims

| Claim | Independent result |
| --- | --- |
| 82 automated Rust tests | Confirmed before edits, with one additional opt-in BlueZ property test ignored by default |
| 53 reference vectors and 22 Python tests | All 53 pass in 15 parity tests. The 22 Python tests also pass independently using the reference checkout's existing virtual environment |
| Formatting, Clippy including pedantic, release build | Confirmed. The original executable was 11,069,272 bytes and the stabilized one is 11,129,320 bytes |
| No Python runtime, egui, separate engine thread and latest-state delivery | Confirmed by source, dynamic dependencies and isolated execution |
| Native Linux backends | X11 and BlueZ use Rust protocol clients. Audio is Rust supervision and analysis around the PipeWire utilities `pw-record` and `pw-metadata` |
| Rust 1.88 build requirement | Incorrect. The locked egui/eframe family requires Rust 1.95 and BlueZ dependencies also exceed 1.88. The declared minimum and README were corrected without changing dependency versions |
| Damaged configuration protected | Incomplete before stabilization. A second damaged file could replace the recovery copy, and a failed recovery move could allow later overwrite |
| Physical Bluetooth functionality | Still needs the separate [hardware session](HARDWARE_CHECKLIST.md) |
| Python preserved, Git uninitialized | This audit changed neither the reference checkout nor Git state |

## Confirmed defects and fixes

| Severity | Component | Defect and resolution |
| --- | --- | --- |
| High | `core/src/config.rs` (`parse`, `load`, `save`) | Recovery could overwrite an older backup or permit overwriting the original after a failed recovery. Backup names are collision-free, failed backups preserve the original, save rejects unreadable or unsupported on-disk files, and atomic replacement uses a private exclusive temporary file. Validation rejects malformed numeric ranges, geometry and colors before they reach the engine. Tests cover two recoveries, future schemas, invalid values, Unix file permissions, Unicode and large valid coordinates. |
| High | `devices/src/bluez.rs`, `driver.rs` | Cancellation after Device1.Connect but before completing GATT initialization could leave the device connected. The scheduler now retains the pending attempt through initialization and closes it on cancellation. GATT monitor tasks are aborted on drop, and system bus methods have a 10 s bound in addition to shorter operation-specific deadlines. Physical cancellation behavior still needs hardware verification. |
| Medium | `core/src/engine/runner.rs`, `app/src/app.rs` | Queue overflow could evict an accepted control command. Events now stop entering at 48 queued messages, preserving 16 of 64 slots for other commands. Full queues reject explicitly, the UI reports the error, and already-accepted commands retain FIFO order. Shutdown discards queued work before teardown. Queue saturation has a regression test. |
| Medium | `platform/src/linux/x11.rs`, `core/src/engine/engine.rs` | Topology changes required a refresh and unchecked rendering errors could return stale pixmap data. The backend now consumes RandR changes and the engine refreshes output metadata at its existing status cadence. Capture checks XRender requests and rejects invalid geometry. A deterministic test removes and restores a display with changed dimensions. |
| Medium | `devices/src/bluez.rs` | Exact-address lookup could select an object belonging to another adapter or a blocked device. Selection is scoped to the adapter and deterministic for duplicate eligible objects. |
| Medium | `devices/src/simulated.rs` | Repeated emulated reconnects left old watch channels in the registry. Closing a session now removes only that session’s channel. A regression test repeatedly closes a session while another is still live. |
| Low | `app/src/cli.rs`, `main.rs` | An out-of-range timer could reach duration construction. The parser now rejects it. Headless Events and Static can start without X11; the graphical session still requires X11. |

## Architecture and parity review

- Geometry in `geometry.rs`, `projection.rs`, `spatial.rs` and `masks.rs` resolves local layouts into ordered XYZ receiver points. Reverse order preserves the point set and changes the hardware correspondence. Bake resolves distance, direction, sample weights, sparse emitter taps, audio attenuation and geometric masks. Per-frame work reads colors and weights and blends them. The cache keeps plans for multiple displays (up to 12 plans, oldest insertion evicted) and keys Direct and Virtual separately. Its geometry signature incorporates settings and native point counts. Preview visibility gates virtual lighting work. No asynchronous bake was added.
- `numeric.rs` isolates compatibility summation and norms. Floating distance ties can change discrete emitter indices. Keeping the compensated implementations preserves existing exact-index vectors. Independent tests cover cancellation in summation, subnormal and huge norms, coincident reversed points outside room bounds and an empty Virtual scene. The small negative azimuth regression exercises a remainder rounded to one full turn. Poles and modular wrap are covered by geometry tests. [MATH.md in the Python handoff](../../../../tests/ScreenGlow/porting/MATH.md) supplies the fixture tolerances. Packet bytes, discrete indices and masks are compared exactly.
- `engine/engine.rs`, `compositor.rs`, `events.rs` and `routing.rs` keep base smoothing before audio, followed by decorative effects, notifications and manual override. Transient layers are evaluated over newly composed bases and expire independently of capture. Tests cover frame deduplication, cursor delay, Events-only isolation, audio route transitions, masks and event priority. `engine/runner.rs` synchronizes latest settings, presence and commands under one condition variable. It waits until the next deadline and joins the engine worker on shutdown. Fixed-rate sampling is conditional, static composition settles, and preview output follows visibility. The headless wrapper separately checks its termination condition approximately every 100 ms.
- The scheduler has one task per device on a shared Tokio runtime, with a replaceable latest-frame slot, single operation in flight, per-device rate gate and identical-payload suppression. Power operations have a separate path. Mock cases cover replacement, slow links, disconnection, reconnect, and nonblocking action on other devices. The notification forwarding regression fills a one-element consumer buffer while draining a complete source stream. A `try_send` prevents notification backpressure from blocking the shared D-Bus dispatcher.
- `protocol.rs` and `link.rs` match exact wrap, sequence, power, state, single-color and segmented vectors. The 18-point packet is exactly 87 bytes: wrapper and E1 picture header followed by 18 HSV point records. Rust resolves the write and notify characteristics, subscribes before the state exchange, obtains capacity from ATT MTU (or via AcquireWrite), and sends one `WriteValue` with `type=command`. An 87-byte payload requires ATT MTU of at least 90. No fragmentation is inferred. A returned D-Bus method means a host-side write completed, not an ATT acknowledgement or a visible change. `GetManagedObjects` passed against the local BlueZ service without scanning, connecting or changing state.
- X11 discovery was compared read-only against RandR tool output on the workstation. XRender composites on the server and requests only the 128×72 pixmap. In private Xvfb, Rust and the reference C helper produced the exact same 27,648 RGB bytes from a solid scene. That experiment covers one server visual and one frame pattern. PipeWire metadata parsing, stereo PCM parsing and conditional monitor startup/stop were checked by code and isolated tests. Changing the real default sink and validating playback loopback on a live session remain pending.
- The egui Room, Lighting, Audio, Devices, Events and Scenarios controls were inspected for functional coverage. A private software-rendered Xvfb session exercised GUI startup and SIGTERM shutdown. Interactive room editing and minimized window behavior were checked by source and engine tests, with no full GUI interaction automation. Linux-specific I/O is outside portable core. The only project-owned unsafe code reviewed is the counting allocator in the benchmark. Dependency review used the manifests, lockfile, dependency tree and dynamic linkage. A current vulnerability-database scan was unavailable.

## Independent measurements

Commands: `cargo bench -p screenglow-core --bench core`, `cargo bench -p screenglow-devices --bench scheduler`, and the reference `tools/benchmark.py` (see [PERFORMANCE.md](PERFORMANCE.md) for reproduction details). Builds use release optimizations. Core sampling uses 80 changing 128×72 RGB frames. Each Rust spatial and composition case uses 120 frames and consumes results through `black_box`. The table shows one bake per case. CPU timings use the same host. Mapping footprints are implementation estimates rather than process RSS.

| Case | Python | Rust independent result |
| --- | ---: | ---: |
| Changed-frame sampling, ms | 1.115 median | 0.0110 median / 0.0111 p95 / 0.0164 max |
| Direct, 50 devices, sampling from baked space + composition, ms | 1.231 + 0.049 medians | 0.0201 + 0.0023 medians; component p95s 0.0222 + 0.0024 |
| Heavy Virtual, 50 devices, 32 emitters, 128×64, bake ms | 47.51 | 5.432 |
| Heavy Virtual, mapping KiB | 2403.2 | 964.3 |
| Heavy Virtual, spatial + composition, ms | 3.844 + 0.557 medians | 0.0833 + 0.0057 medians; component p95s 0.0916 + 0.0060 |
| Headless Xvfb API smoke, five seconds each | Not independently measured | peak RSS 6568 KiB Screen, 6352 KiB Static, 5808 KiB Events without DISPLAY |

The heavy scene agrees with the prior approximate 5.5 ms bake. Tests covered 1/4/20/50 receivers, up to 32 emitters, four field resolutions, mixed geometries, and 15/30/60 target lighting rates. At 20 receivers with eight emitters and a 64×32 field, median spatial time was about 0.029 ms. No allocations occurred inside the warmed synthetic spatial and mix loops. The benchmark as a whole allocated memory, as does the application for capture replies, snapshots and configuration.

The paced 50-device mock at 60.1 producer FPS and 20 Hz cap sustained 19.6 completed writes/s/device in the three-second sampling run, coalesced 6000 replacements and used 1.0% process CPU. This is close to the prior 1.3% result. `publish` took 39.1 µs on average. At most one pending frame was present per device. The mock measures neither radio capacity nor GATT or optical latency. It does support a 20-device software scheduling workload.

On Xvfb, static Screen content captured at 30 Hz (about 0.17 ms call time), with composition settling once the frame stopped changing. The headless Screen and Static processes had 483 and 186 voluntary context switches respectively over five seconds; these are process counters, not a count of individual task wake-ups. Events and Static showed zero capture FPS. The isolated GUI used software GL and about 116 MiB peak RSS; there is no matched Python GUI run or GPU-accelerated comparison. Game impact, optical delay, physical reconnect time, real multi-device BLE throughput and running audio wake-up costs require separate experiments.

## Verification and remaining work

- `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace`, and `cargo build --release` pass. The test suite now passes 91 tests; the extra BlueZ property test passes separately.
- `tools/check-reference-vectors.sh` verifies fixture reproduction and parity. The reference's 22 Python tests pass with its virtual environment. No reference fixtures were edited.
- [Hardware checklist](HARDWARE_CHECKLIST.md) covers the still unverified physical transport and restoration sequence. General release readiness is conditioned on that session. An address identifies an accessible lamp and does not guarantee acquisition from another Bluetooth client.
- Config replacement is atomic for ordinary single-process use. Concurrent edits from multiple instances are not coordinated, and a filesystem without hard links cannot perform automated recovery. In that case the app reports the error and retains the original.
- [Windows port plan](WINDOWS_PORT_PLAN.md) details the remaining system integrations and acceptance work.
