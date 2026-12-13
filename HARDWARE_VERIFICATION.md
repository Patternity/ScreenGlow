# Linux hardware verification

Tested on 2026-12-12 with one LunaLight 51FA (IOTBT1FA), the internal xell adapter, BlueZ 5.72, X11 on Mutter, an NVIDIA RTX 3070 Ti and PipeWire playback. All desktop runs used scratch configuration roots. The reference checkout and user configuration were read-only. PASS below identifies the particular observation or measurement listed in that row. Visible light output requires a separate human observation.

## BLE and lifecycle

| Scenario and expectation | Observation and method | Result |
| --- | --- | --- |
| Discover the expected device | ScreenGlow's production discovery returned one compatible candidate and matched the stored address. A separate availability scan observed approximately −58 to −67 dBm. | PASS |
| Connect from the stored address without manual discovery | A fresh probe opened the link using the configured address. Production code can look for that exact address if BlueZ has no cached path. No bonding was required. | PASS |
| Resolve the SurpLife GATT profile | BlueZ exposed service FFFF, FF01 write and FF02 notify. The original Rust transport reached BlueZ Connected but failed to initialize the SurpLife GATT profile. The corrected transport completed setup. | PASS after fix |
| Subscribe and query state | BlueZ reported FF02 Notifying and the scheduler parsed power and **18 native points** from the returned state. Initial power was off. | PASS |
| Negotiate enough capacity for one full frame | BlueZ's ATT MTU property was **186 bytes**, giving **183 bytes** of value capacity. FF01 reported write-without-response. The production encoder and scheduler completed 87-byte writes using `type=command`; parity vectors matched the Python wire bytes. Controller-level packet capture was unavailable to the unprivileged user. | PASS for host transport |
| Show red, green, blue, white, turquoise and black, then sweep all 18 points | The probe submitted dim full colors, black, one white point at each native index, a gradient and reversed endpoints. Connected status and successful host writes were observed. Optical accuracy, physical end order, and independent illumination of all 18 positions await visual confirmation. | PARTIAL |
| Switch power and resume current frames | The production scheduler confirmed true → false → true from device notifications. Sending the current frame resumed after on. The scheduler gates dynamic frames during a power-off request, with existing automatic coverage. | PASS for protocol state |
| Coalesce excess frames without FIFO buildup | The real link stayed near 20 writes/s under a 30 or 60 FPS producer. Pending count sampled as zero or one and coalescing increased under overload. | PASS |
| Recover own connection and deliver newest state | One forced Device1 disconnect on the test connection only. BlueZ returned from Disconnect at 00:28:25.926 UTC; connection was observable again at 00:28:28.022, GATT setup completed at 00:28:28.086, and the current frame write completed at 00:28:28.130. Recovery was approximately **2.20 s** from the Disconnect response to the first write, or 3.99 s from initiating the disconnect. | PASS |
| Stop and release | UI Stop produced Disconnecting and BlueZ Connected=false approximately **2.56 s** after the timestamp just before the click. Closing the active standalone probe took 2.61 and 2.75 s in two runs. | PASS |
| Connection timeout and teardown under deliberate stalls | Initial faulty-port attempt was stopped and released the connection in ~1.81 s. Forcing a full hardware timeout, cancelling at a controlled GATT instruction, and stopping during a controlled reconnect were not isolated as separate hardware experiments. A stop 400 ms after submission left no connected device, but cancellation was not confirmed to reach GATT setup. | PARTIAL |

### Fixed defect

`crates/screenglow-devices/src/bluez.rs::resolve` read `GattCharacteristic1.Service` with the string accessor. Actual BlueZ uses a D-Bus object path. The Python reference delegates characteristic resolution to Bleak, which uses the service path. Rust now explicitly reads the object path and retains string handling for UUIDs and addresses. The regression test `gatt_characteristic_service_is_an_object_path` encodes the real property type and verifies extraction. Repeated hardware runs then completed GATT setup, notification subscription and picture writes. The encoder, scheduler policy and Python implementation stayed unchanged.

### Measured transport cadence

Each phase generated and submitted every frame for four seconds using the release `hardware_probe` with production trace logging. Counts below cover writes logged by the end-of-phase markers, including any completion from the preceding phase that crossed a marker. The first run's empty probe frame was deliberately rejected before writing a picture and may contribute to the initial coalescing count. Per-phase write duration is time awaiting the host GATT send, and mailbox time is the time between the newest eligible submission and start of that send.

| Producer FPS | Generated / submitted | Completed in interval | Observed steady writes/s | Cumulative coalesced at marker | Mean / median / p95 write ms | Mean mailbox ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 15 | 60 / 60 | 58 | 15 | 3 | 0.260 / 0.260 / 0.295 | 0.110 |
| 30 | 120 / 120 | 78 | 19–20 | 46 | 0.264 / 0.256 / 0.308 | 16.987 |
| 60 | 240 / 240 | 78 | 19–20 | 206 | 0.259 / 0.255 / 0.295 | 8.606 |

No picture write errors appeared in the cadence runs. Observed transport-open times (including BlueZ lookup, connect and service resolution) were 2.27 s initially and 1.54 s after forced loss. Subsequent SurpLife GATT initialization took 10 and 18 ms, before the state query. Producer CPU was not separately sampled in these runs. Optical latency, controller transmission timing and the number of simultaneously supportable physical lamps remain unmeasured.

## Desktop, audio and effects

| Scenario and expectation | Observation and method | Result |
| --- | --- | --- |
| Direct on DP-2 and HDMI-0 | Two small, separate animated test windows verified in the monitor geometries. Both manually selected configs captured near 30 FPS and wrote up to 20 Hz. Visible match with the room preview and independent brightness, saturation and smoothing control sweeps still require observation. | PARTIAL |
| Follow Cursor | Moved the cursor into each output region and restored its original position. Engine logs changed active output from DP-2 to HDMI-0 while capture and BLE were live. | PASS for output selection |
| Virtual with directional map and emitters | Ran Virtual with the real device at 64×32 and two existing emitters. Live capture, baking, composition and hardware writes recorded. Moving emitters, radius and intensity sweeps, attenuation and multiple resolutions were not isolated during physical output. | PARTIAL |
| Playback loopback and audio modulation | A quiet generated transient track played into the existing default headset sink. PipeWire showed both `pw-record` inputs connected to the sink's stereo **monitor** ports. Static-base Virtual with spatial audio produced changing BLE writes while screen capture remained zero. Other desktop audio could also contribute. Independent measurement of the optical envelope and RGB ratios is pending. | PARTIAL |
| Routing and output switches | Existing regression tests check route changes and stream gating. The live default output was left unmodified. Spatial Audio was enabled in the tested configuration. | PARTIAL |
| Events-only and notification preview | Events-only displayed zero screen capture and no persistent composition when settled even with the audio option enabled. Clicking Preview Event for Task completed caused composition and BLE writes, which stopped after expiry. Physical top two, red error, mask and priority interactions remain unverified visually. | PARTIAL |
| Desktop launch, import, editor and persistence | Opened hardware-accelerated egui in the normal desktop and exercised manual launch, Start via CLI, Events tab, Preview Event and Stop. A separate isolated import saved both displays and a typed BLE device in format 1 without changing the source copy. A separate Bluetooth-disabled desktop run verified Iconic/Hidden and Normal/Focused states through X11. Editor interactions and full scenario controls were not independently verified. | PARTIAL |

### Desktop resource samples

Release GUI process on the physical X11 desktop. The process opened NVIDIA GPU resources, confirmed by its mapped NVIDIA driver libraries and device handles. CPU % is process CPU time per wall time as logged by ScreenGlow (100% equals one logical core). RSS is total resident process memory in MiB, including shared pages. Values are ranges of settled two-second samples, excluding startup. Different scenarios show different screen content and renderer activity, so these are spot measurements, not controlled cross-mode comparisons.

| Scenario | CPU % | RSS MiB | Capture FPS | Composition FPS |
| --- | ---: | ---: | ---: | ---: |
| Visible idle | 0–0.5 | 132.1 | 0 | 0 |
| Direct DP-2 | 4–4.5 | 77.3 | 30 | 30–30.5 |
| Direct HDMI-0 | 4–5 | 77.3 | 30 | 30 |
| Virtual 64×32 | 2.5–4 | 77.4 | 30 | 19.5–27 |
| Static base with Virtual spatial audio | 4–4.5 | 77.1 | 0 | 30–30.5 |
| Events-only, settled | 0–0.5 | 77.1 | 0 | 0 |
| Direct, minimized, Bluetooth disabled and static desktop | 0.5–1.0 | 77.8 | 30 | 0.5–10 |

Visible Direct UI passes were about 74/s in two settled samples, against about 1/s visible idle. These are counts of egui UI calls, not display presentation FPS. Minimize and restore were independently verified through X11 state changes in the Bluetooth-disabled run. Its hidden interval showed approximately 0.4 UI calls/s across the restore boundary. A matched minimized hardware run, matched Python GUI measurements, and complete context-switch comparisons are unavailable.

## Reproduction and remaining work

```sh
cargo build --release --example hardware_probe
SCREENGLOW_PROBE_TRACE=1 ./target/release/examples/hardware_probe BLE_ADDRESS
```

The example uses the production scheduler and transport. Commands include `scan`, `connect` (only state query, intentionally empty picture), `status`, `visual`, `15`, `30`, `60`, `off`, `on`, `release` and `quit`. The output logs addresses to the local terminal. Run it with the lamp available and the ordinary app stopped. Preserve the observed initial power state. The state notification does not report previous RGB values. The test ended by restoring the original off power state (confirmed by notification). BlueZ reported Connected=false and Discovering=false. No ScreenGlow, probe, test video or PipeWire test processes were left running.

The full workspace passed formatting, strict Clippy and 92 tests. All 53 reference vectors reproduced byte-for-byte and all 22 Python reference tests passed. The existing release app was rebuilt. The hardware result confirms native Linux transport on this lamp and a viable basis for starting the Windows port, with the remaining Linux visual and audio-route observations documented above. The Windows transport itself will require a separate hardware run.
