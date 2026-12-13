# ScreenGlow native X11 stress test

## Scope and setup

The tested executable was the audited Linux release from `dist/linux-x86_64/screenglow` (SHA-256 `f304a5a4a3569baf1220bc1039e1a89f6232a25c127ad37dbada057e5ca5ba0d`). The app ran on the user's real X11 session. GLX reported direct rendering and **NVIDIA GeForce RTX 3070 Ti/PCIe/SSE2**, OpenGL 4.6.0 NVIDIA 620.70.06. Both the calibration and stress processes mapped NVIDIA GL libraries; NVIDIA's per-process monitor classified the stress PID as a graphics client. The tested GUI was moved to HDMI-0 and measured with a 1320×820 client area. Screen capture stayed on DP-2 (5504×2304 X11 desktop pixels). The user played video with audio in Chrome; PipeWire attached ScreenGlow to the default Logitech PRO X stereo output's monitor ports. No video or PCM samples were saved. Screenshots are from the ScreenGlow test window.

The original Rust and Python room files were backed up, checked by SHA-256, and used read-only. The independent room retained the saved LunaLight identifier, coordinates, layout and order. The test capped room brightness at 55%, disabled unsolicited connection pulses, and used 30 Hz capture/composition/directional update, a 15 Hz engine preview cap and a 20 Hz per-device update cap. The test did not require a Linux package installation or change system graphics, audio or Bluetooth settings. Probe utilities were extracted in the private test directory.

## Receiver load and limitation

| Room item | Quantity | Configured points each |
| --- | ---: | ---: |
| Real LunaLight | 1 | 18 |
| Vertical receiver | 20 | 18 |
| Horizontal receiver | 10 | 18 |
| Ceiling strip | 8 | 60 |
| Angled receiver | 6 | 24 |
| Matrix | 5 | 64 (8×8) |
| Separate local emitters in E | 32 | Mixed layouts |

The configuration contains 50 receivers and 1,502 configured geometry points. The existing app creates a default `SimulatedNetwork` whose devices all announce 18 native points. The engine honors negotiated capacity, so the steady-state load was **900 independently addressed receiver points**, including **18 real points**. ScreenGlow resampled the desired layouts to those capacities; the real scene did not execute a 1,502-point hardware dispatch. The existing SurpLife codec has a 61-point maximum for one device, so the 64-point matrix also cannot be represented as a single native SurpLife frame. The test used the unchanged release, one real production BLE link and 49 in-memory production scheduler links. Running 49 emulated links provides no evidence about radio capacity for 49 BLE peripherals.

## Measurement method

Process CPU percentages use `/proc` user/system tick deltas over approximately two seconds. 100% is one logical core. System CPU uses aggregate busy time across 16 logical CPUs. Player CPU and RSS aggregate Chrome processes; that RSS includes shared pages counted in more than one process and is not unique physical memory. The app numbers exclude its audio child processes. NVIDIA utilization, decoder utilization and VRAM are system-wide snapshots. Decoder utilization was reported as zero by the sampled counter; this does not establish the browser's decode path. Sample latency is host time, and GATT completion and mailbox delay do not measure optical response.

Capture, composition and UI rates are application counters. Spatial and composition timings are medians of the logged interval means. Preview snapshots have a 15 Hz engine cap but the release does not expose a standalone counter for their actual frequency. The application does not expose allocation rate or exact radio retransmission counts. "Peak RSS" is the process high-water mark up to that interval. Monitoring recorded no screen contents, media metadata, raw audio, or browser command lines. The released app wrote color-derived performance metadata only. The lamp MAC was redacted from the shared app logs.

## Results

The baseline and the app stages used the same user session and playback output. The browser load varied across the video sequence, and the short E interval included a playback interruption. The restarted ten-minute E run is the useful maximum-load measurement. Process CPU is a direct measurement of ScreenGlow, while subtraction of the system-wide percentages is not a controlled estimate of its contribution.

| Stage | Time s | App CPU % | Engine % | UI % | System CPU % | Player CPU % | GPU % | Decode % | VRAM MiB | RSS median / peak MiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| background-video | 32.5 | 0.00 | 0.00 | 0.00 | 2.91 | 32.24 | 31.00 | 0.00 | 2104.00 | 0.0 / 0.0 |
| A | 32.5 | 1.97 | 0.49 | 1.23 | 4.19 | 44.05 | 30.50 | 0.00 | 2129.00 | 77.5 / 78.6 |
| B | 32.5 | 4.18 | 0.98 | 2.95 | 6.84 | 87.59 | 32.50 | 0.00 | 2120.00 | 83.5 / 85.7 |
| C | 32.5 | 3.94 | 0.49 | 2.46 | 4.48 | 51.18 | 23.00 | 0.00 | 2309.50 | 86.3 / 88.0 |
| D | 32.5 | 5.20 | 0.49 | 4.18 | 2.05 | 13.54 | 22.00 | 0.00 | 2201.00 | 84.2 / 86.5 |
| E | 32.5 | 2.48 | 0.49 | 1.48 | 1.50 | 8.12 | 17.00 | 0.00 | 2250.50 | 85.7 / 87.3 |
| E-map | 32.5 | 7.38 | 1.48 | 5.41 | 3.62 | 34.69 | 35.00 | 0.00 | 2062.00 | 90.5 / 91.7 |
| F | 34.5 | 7.87 | 1.48 | 5.91 | 3.73 | 35.92 | 26.00 | 0.00 | 2061.00 | 90.5 / 91.7 |
| G | 34.5 | 1.48 | 0.98 | 0.00 | 2.90 | 31.47 | 28.00 | 0.00 | 1964.00 | 90.5 / 91.7 |
| E-soak | 601.7 | 7.38 | 1.48 | 5.41 | 3.88 | 37.88 | 36.00 | 0.00 | 2165.00 | 90.5 / 91.7 |
| H-two-native | 32.5 | 0.98 | 0.00 | 0.98 | 4.91 | 57.81 | 25.50 | 0.00 | 2250.50 | 80.3 / 81.3 |
| H-complex | 34.5 | 7.38 | 0.98 | 5.41 | 3.18 | 34.42 | 34.00 | 0.00 | 1953.00 | 90.5 / 91.7 |

| Stage | Capture / composition / UI FPS | Capture / sampling ms | Spatial / compose ms | Bakes / invalidations delta | BLE / sim Hz | BLE write / mailbox ms | BLE max waiting | Sim max waiting |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 30.0 / 23.5 / 22.0 | 0.735 / 0.010 | 0.002 / 0.008 | 0 / 0 | 19.0 / — | 0.26 / 9.09 | 1 | — |
| B | 30.0 / 24.5 / 21.8 | 1.370 / 0.010 | 0.051 / 0.080 | 0 / 0 | 20.0 / 12.0 | 0.26 / 18.27 | 1 | 1 |
| C | 30.0 / 23.0 / 21.0 | 0.655 / 0.009 | 0.048 / 0.075 | 0 / 0 | 17.0 / 13.0 | 0.24 / 17.77 | 1 | 1 |
| D | 30.0 / 30.0 / 39.9 | 1.025 / 0.005 | 0.015 / 0.051 | 0 / 0 | 17.0 / 15.0 | 0.20 / 0.07 | 1 | 1 |
| E | 30.0 / 11.5 / 12.7 | 0.470 / 0.005 | 0.160 / 0.064 | 0 / 0 | 3.0 / 3.0 | 0.23 / 2.66 | 1 | 1 |
| E-map | 30.0 / 30.0 / 36.5 | 1.535 / 0.009 | 0.168 / 0.076 | 0 / 0 | 19.0 / 19.0 | 0.25 / 14.80 | 1 | 1 |
| F | 30.0 / 30.0 / 37.2 | 1.010 / 0.010 | 0.173 / 0.076 | 0 / 0 | 19.0 / 19.0 | 0.24 / 17.23 | 1 | 1 |
| G | 30.0 / 29.0 / 0.0 | 0.490 / 0.008 | 0.132 / 0.074 | 0 / 0 | 19.0 / 19.0 | 0.23 / 5.31 | 1 | 1 |
| E-soak | 30.0 / 30.0 / 36.5 | 0.930 / 0.009 | 0.173 / 0.077 | 0 / 0 | 19.0 / 19.0 | 0.25 / 11.15 | 1 | 1 |
| H-two-native | 0.0 / 29.0 / 15.0 | 0.000 / 0.000 | 0.003 / 0.002 | 0 / 0 | — / — | — / — | — | — |
| H-complex | 0.0 / 30.0 / 37.0 | 0.000 / 0.000 | 0.175 / 0.078 | 0 / 0 | 19.0 / 18.0 | 0.25 / 14.18 | 1 | 1 |

- **A/B/C.** One receiver used 1.97% of a logical core. The 50-receiver Physical room used 4.18%. B had no selected fixture, hence no mapping computation even though the canvas toggle appeared enabled in the screenshot. C selected Matrix 03 and displayed its exact display map and Side View. The top-down overlay toggle was off during that sample. The measured 3.94% versus 4.18% is a comparison across different foreground media loads, so it does not isolate a marginal overlay cost.
- **D/E.** Physical with audio used 5.20%. The short Sphere sample straddled a playback interruption. The stable Sphere run used 7.38% with all 32 emitters, a configured 128×64 directional field, and spatial audio. The follow-up E-map run enabled the selected LunaLight's mapping and Side View and also used 7.38% at the observed precision. Spatial evaluation in the longest Sphere run took about 0.173 ms and composition about 0.077 ms per invocation. The comparison with B includes emitters, model, audio and different content, so the emitter-only and audio-only costs are not isolated.
- **F.** The production Glow Events editor reported completion for the green Top 2 event on one lamp and two points, the Ceiling group event on eight receivers and 144 points, and the custom region event on 18 lights and 248 points. Event expiry and continued live capture were observed. The region event was triggered after the F process sample, in the same running configuration. Screenshots show the geometric selection and event states. Optical color, timing, audio reactivity and return to the correct visible current colors require the user's visual observation.
- **G.** X11 verified Iconic/Hidden and later Normal/Focused. CPU fell from 7.38% in E-map to 1.48% of a logical core and the GUI thread dropped to 0% median while capture remained at 30 FPS and both receiver classes stayed around 19 Hz. A new preview-off plan was created at the transition before the sampled G interval. Further frames reused it.
- **H.** At the same 1320×820 client area and 128×72 sampling resolution, two emulated fixture previews running the moving marker used 0.98% process CPU at 15 UI FPS on NVIDIA. The previous llvmpipe benchmark obtained about 43–46% in its comparable two-fixture selected-scene measurements. This is a renderer comparison, with minor overlay and playback differences. The 50-receiver Sphere calibration used 7.38% and kept the BLE link and 49 emulated links active. Both calibrations suspended desktop capture. Finishing the complex calibration resumed 30 FPS screen capture and continued physical delivery.

## Stability and delivery

The 601.7-second Sphere soak monitored browser playback every 20 seconds, with playback active at every sampled check in the restarted run. The RSS median of the first and last minute was 90.5 MiB. The sampled maximum process high-water mark was 91.7 MiB. The five app threads were stable. The initial incomplete soak is stored separately so that the completed interval is reproducible.

In the 301 application metric windows of the soak, the BLE link and all 49 emulated links remained connected in the sampled states. The stable plan had zero new bakes and zero invalidations. Lifetime totals at the end were three bakes, 20,268 hits, one initial capacity-related invalidation, three signature computations and one retained plan. The distinct preview-off key was prepared once when minimizing. Events, moving patterns and audio did not cause additional invalidations at stable geometry.

The physical median was 19 writes/s, a 0.25 ms host write duration and an 11.15 ms mailbox delay. The simulated median was also 19 writes/s per receiver. Physical and simulated links each exposed at most one waiting frame per device. The sampled coalescing counters grew by 2,970 on BLE and by 138,472 across the simulation links in the soak. Those replacements represent discarded superseded states. The healthy link run did not exercise an intentionally stalled BLE link, so it supports coexistence with a real rate-limited link and does not establish fault behavior under a deliberate radio stall.

## Artifacts and final state

- [Raw measurements](docs/results/real-world-stress-test/) include process CSVs, application logs, GL renderer confirmation, window-manager state, sink monitor route, timestamps, and small sampling and summarization utilities.
- [Screenshots](docs/screenshots/stress-test/) cover Physical, Sphere, selected mapping with Side View, two native calibration scales and all three event targets.
- Reusable test configuration: `/home/lexx/.local/share/screenglow-stress.ymlcO9/E/screenglow-rs/config.json`. Backups of the original rooms: `/home/lexx/.local/share/screenglow-stress.ymlcO9/backup/`. The config contains the real device identifier and stays in the user-local test directory.
- ScreenGlow remained running on HDMI-0 in the 50-receiver, 32-emitter Sphere scene with audio effects. DP-2 video capture and the LunaLight connection were confirmed after leaving calibration. The tested session left browser playback running.
