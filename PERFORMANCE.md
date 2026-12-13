# Performance

See the [independent spatial and performance audit](PERFORMANCE_REGRESSION_AUDIT.md) for measured repaint costs, plan reuse and release verification.

See [Linux hardware verification](HARDWARE_VERIFICATION.md) for the physical LunaLight session and desktop measurements.

See [the independent stabilization measurements](AUDIT_REPORT.md#independent-measurements) for release reruns and isolated smoke results.

All numbers were measured on 2026-12-12 on the same machine as the reference measurements
(Ryzen 7 7700X, Ubuntu 24.04.4, kernel 7.0, X11/GNOME, RTX 3070 Ti). Rust figures use the
release profile; Python figures come from re-running the reference's own
`tools/benchmark.py` on the same day. These are spot timings (medians of 110 frames after 10
warm-up frames), not statistical confidence intervals.

## Portable core: Rust vs Python on identical scenes

`cargo bench -p screenglow-core` reproduces `tools/benchmark.py` scene for scene (same fixture
geometry, 8 rotating palettes, Direct legacy bars or mixed Virtual layouts with emitters,
`preview=False`). "Spatial" is `plan.render`, "Mix" is `compositor.render`.

| Devices | Emitters | Sphere | FPS | Cells (Py = Rust) | Bake ms Py → Rust | Mapping KiB Py → Rust | Spatial ms Py → Rust | Mix ms Py → Rust |
| ---: | ---: | --- | ---: | ---: | --- | --- | --- | --- |
| 1 | 0 | Off | 30 | 0 | 0.13 → 0.012 | 18.5 → 4.8 | 0.028 → 0.0005 | 0.001 → 0.0001 |
| 4 | 0 | Off | 30 | 0 | 0.40 → 0.010 | 69.4 → 19.0 | 0.104 → 0.0017 | 0.004 → 0.0002 |
| 20 | 0 | Off | 30 | 0 | 2.06 → 0.083 | 340.6 → 95.1 | 0.518 → 0.0081 | 0.020 → 0.0009 |
| 50 | 0 | Off | 30 | 0 | 4.67 → 0.170 | 849.8 → 237.8 | 1.300 → 0.0200 | 0.055 → 0.0023 |
| 1 | 1 | 16×8 | 15 | 8 | 0.30 → 0.022 | 36.5 → 10.7 | 0.036 → 0.0009 | 0.014 → 0.0002 |
| 4 | 4 | 32×16 | 30 | 94 | 2.07 → 0.163 | 244.7 → 59.2 | 0.344 → 0.0067 | 0.051 → 0.0005 |
| 4 | 4 | 64×32 | 30 | 160 | 2.31 → 0.166 | 287.8 → 67.4 | 0.376 → 0.0070 | 0.051 → 0.0005 |
| 20 | 16 | 64×32 | 60 | 371 | 12.85 → 1.288 | 993.3 → 337.1 | 1.526 → 0.0324 | 0.216 → 0.0021 |
| 50 | 32 | 128×64 | 60 | 906 | 44.51 → 5.454 | 2403.2 → 964.3 | 3.965 → 0.0850 | 0.567 → 0.0057 |

- Changed-frame color sampling (128×72): Python 1.150 ms, Rust 0.011 ms.
- The number of baked directional cells is identical in every scene, an extra parity signal.
- Mapping footprint: Python traverses object graphs (`deep_size`); Rust sums heap capacities of
  the baked vectors (`SpatialPlan::footprint`). The methods differ; the order of magnitude is
  what is comparable.
- **Allocations:** after warm-up, a frame (spatial render + composition) performs **0** heap
  allocations in every scene (counted with a forwarding global allocator in the benchmark
  binary). Python's equivalent metric was 0.5–139 KiB of traced peak allocation per frame.
- The largest bake (50 devices, 32 emitters, 128×64) takes ~5 ms, well inside one 60 Hz
  frame, so baking remains synchronous; dragging still throttles rebakes to 10 Hz.

Additional configurations (same benchmark): 20 devices Direct vs Virtual 64×32 with 8
emitters at 15/30/60 FPS, spatial render 0.007–0.011 ms vs 0.029 ms; each of the six layout
shapes alone renders in 0.0005 ms. Rates do not change per-frame cost; they change how often
frames are computed.

## Device scheduler under load

`cargo bench -p screenglow-devices`: emulated 18-point devices (full protocol path, no radio),
a producer publishing a changed frame for every device at 60 FPS, a 20 Hz cap per device.

| Devices | Producer FPS | Writes/s per device | Coalesced (3 s) | Max devices pending at once | `publish()` | Process CPU |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 60 | 19.6 | 120 | 1 | 4.4 µs | ~0% |
| 4 | 60 | 19.6 | 480 | 4 | 8.0 µs | 0.3% |
| 20 | 60 | 19.6 | 2380 | 20 | 28.4 µs | 0.7% |
| 50 | 60 | 19.6 | 5950 | 50 | 52.8 µs | 1.3% |
| 4 (120 ms writes) | 30 | 8.0 | 344 | 4 | 4.3 µs | 0.3% |

Each device holds at most one pending frame by construction (no FIFO), so "pending" never
exceeds the device count. A device whose writes take 120 ms settles at ~8 writes/s and skips
stale frames instead of queueing them; other devices are unaffected. All device tasks share
one runtime thread. Reference hardware measurement for comparison: 20 writes/s under a 30 FPS
producer on a real LunaLight (not repeated here, see pending hardware verification).

## Desktop process

Headless engine with two emulated devices and one virtual emitter on the live X11 session
(DP-2, 5504×2304 logical), `--headless --no-bluetooth`, sampled from `/proc` over 5 s:

| Mode | CPU | RSS | Threads |
| --- | ---: | ---: | ---: |
| Stopped (idle) | 0% | 5.5 MiB | 5 |
| Direct, screen capture 30 FPS | 0.6% | 6.3 MiB | 5 |
| Events only | 0% | 6.0 MiB | 5 |

- X11 capture: 0.45–0.66 ms per capture in the engine (reference: 0.68–1.28 ms); the
  composite-and-readback pair alone measured 0.11 ms (`x11_probe`). Captured bytes are
  identical to the reference `capture.so` on a static output.
- With the GUI on a private Xvfb display (software OpenGL via llvmpipe) the window used
  ~125 MiB RSS and ~5–6% CPU while idle at ~1 UI frame per second; that CPU is llvmpipe
  rasterization. The reference GUI on the real desktop used 0.7% CPU and 75 MiB when
  stopped. **The Rust GUI was not measured on the real GPU desktop** to avoid opening windows
  on the user's session; that measurement is pending.
- Release binary: 11 MiB (stripped).

## Not measured

Optical latency, GPU cost of XRender per process, game FPS impact, the GUI on the hardware
GL desktop, real BLE throughput/MTU/reconnect timings (pending hardware verification).

## Stage 2026-12-12 reruns (same machine, release profile)

`cargo bench -p screenglow-core --bench core` now pins the projection explicitly. The default
run uses the reference models (cone in Direct, directional sphere in Virtual), so its numbers
are comparable with the tables above; `SCREENGLOW_BENCH_PROJECTION=physical` measures the new
Physical Display projection.

| Case | Previous (reference) | Rerun, reference models | Rerun, Physical model |
| --- | ---: | ---: | ---: |
| Changed-frame sampling 128×72, median ms | 0.0110–0.0119 | 0.0110 | 0.0110 |
| 50 devices Direct, spatial + mix medians ms | 0.0201 + 0.0024 | 0.0202 + 0.0024 | 0.0202 + 0.0023 |
| 50 devices + 32 emitters, 128×64, bake ms | 5.38–5.45 | 5.48 | 4.97 (no sphere cells) |
| Same, spatial + mix medians ms | 0.0833–0.0850 + 0.0057 | 0.0849 + 0.0058 | 0.0761 + 0.0055 |
| Same, mapping KiB | 964.3 | 966.2 | 775.2 |
| 20 devices Virtual 64×32 + 8 emitters, bake / spatial ms | — | 0.85 / 0.029 | 0.70 / 0.028 |
| Allocations per warmed frame | 0 | 0 | 0 |

`cargo bench -p screenglow-devices --bench scheduler`: 19.6 completed writes/s per device at
the 20 Hz cap for 1, 4, 20 and 50 emulated devices, 5950 coalesced replacements at 50
devices, `publish()` 58 µs at 50 devices, 1.0 % process CPU (previous: 19.6 writes/s, 1.0–1.3 %).

No regression: the reference paths are unchanged within noise and the Physical model is
slightly cheaper (it bakes no directional cells). The headless engine with 30 Hz capture
and two emulated lights used 0.5 % CPU and 6–7 MiB RSS (previous: about 6.5 MiB).

User interface on Xvfb with software rendering (not comparable with the user's GPU desktop
or with Windows Task Manager figures): stopped 2.6 %, running 3.0–3.4 %, running with the
light-mapping overlays and side view 5.5 %, static calibration 3.0 %, animated calibration
88.7 % (redraws at the 15 Hz preview cadence plus egui animation frames; first measured at
144 % before pattern previews were cached as textures); RSS 119–124 MiB. Details in
[UX_REDESIGN_REPORT.md](UX_REDESIGN_REPORT.md#performance-of-the-interface). The user's
Windows observation of up to 1.9 % CPU and about 68 MB is a Task Manager reading on a GPU
desktop, measured differently, and is not compared with these numbers.

## Stage 2026-12-13: color enhancement and capture size

Details and raw files: [COLOR_ENHANCEMENT_REPORT.md](COLOR_ENHANCEMENT_REPORT.md),
`docs/results/color-enhancement/`. Physical model, release profile, same machine.

| Case | Natural (0 % / 0 %) | Vibrance and Shadow 100 % |
| --- | ---: | ---: |
| Changed-frame sampling 128×72, median ms | 0.0127 | 0.0158 |
| 50 devices, spatial median ms | 0.0203 | 0.0457 |
| 50 devices + 32 emitters 128×64, spatial median ms | 0.0764 | 0.1079 |
| Bake ms (unchanged by the sliders) | 4.97–5.03 | 4.97 |
| Allocations per warmed frame | 0 | 0 |

`SCREENGLOW_BENCH_ENHANCE=1 cargo bench -p screenglow-core` reproduces the right column.
The natural path matches the previous rerun within noise. Slider changes cause no bake.

Capture size (XRender, 3440×1440 source, median ms on the real NVIDIA DP-2 output):
128×72 0.096 capture + 0.012 sampling; 256×144 0.636 + 0.048; 512×288 1.548 + 0.21.
Readback 27.6 KB / 111 KB / 442 KB. The quality gain of larger captures was marginal, so
128×72 remains the default.
