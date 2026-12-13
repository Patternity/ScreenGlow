# Color enhancement report

Stage 2026-12-12/13. This stage implements [COLOR_ENHANCEMENT_HANDOFF.md](COLOR_ENHANCEMENT_HANDOFF.md)
using the research in [COLOR_PERCEPTION_RESEARCH.md](COLOR_PERCEPTION_RESEARCH.md). It adds two
live controls, **Color vibrance** and **Shadow depth**, a capture-size experiment and
minimize-to-tray. Raw measurements are in `docs/results/color-enhancement/`. The research
baselines in `docs/results/color-perception/` were left unchanged.

## Result

- **Settings → Lighting** has two new controls, **Color vibrance** and **Shadow depth**,
  each 0–100 %. Both are stored in `config.json` as `color_vibrance` and `shadow_depth`
  (0–1, validated) and default to 0 for new and old configurations. Format version stays 2.
  Older files load with 0, and scenarios do not change either value.
- At 0 % / 0 % the output is the previous output exactly. The legacy sampler path does no
  accent work, all 53 reference vectors still match, and the engine tests compare frames
  exactly.
- The sliders take effect live on the frame already captured. Lighting is not restarted,
  nothing is re-baked and devices are not re-published.
- **Natural colors (A/B)** next to the sliders sends 0 % / 0 % to the engine while it is
  ticked and does not touch the saved values. It allows an instant comparison on the lamp.
- Glow Event colors, emitter event overlays and Manual Override bypass both stages. When
  an event expires the light returns to the current enhanced base.
- **A/B on the physical LunaLight (user, 2026-12-12):** the user approved the result and
  kept 100 % / 100 % in their own configuration. The shipped default stays 0 % / 0 %
  ("natural"), as the handoff asks. Choosing a different default is left to the user.

## Algorithm (`screenglow-core/src/enhance.rs`)

Values are encoded RGB channels in [0, 255]. `V = max`, `C = max − min`, `sat01` clamps to [0, 1].

**Accent statistics (`sampling.rs`).** `Sampler::sample_with_accents` walks the same crop,
stride, bands and membership as the legacy `Sampler::sample`; both share one traversal
(`analyze`). In addition to the natural colors it accumulates, per band and region (left,
centre, right):

- accent strength `q = sat01((C − 40)/120) · sat01((V − 32)/100)`;
- the centroid `A = Σ q·RGB / Σ q`, `Σ q`, `Σ q·C`, mean peak `ΣV/N` and the sample count.

Whole-frame statistics are sums of the bands. The storage (`AccentStats`) is fixed-size and
lives in the screen and calibration sources, so the accent pass makes no allocation.

**Selective Accents (`enhance_palette`).** For each natural region color `B` with support:

- coverage `p = Σq / N`, coherence `k = sat01(chroma(A) · Σq / Σ(q·C))`;
- weight `a = vibrance · 0.72 · sat01((p − 0.018)/0.16) · k²`;
- color `B + a·(A − B)`.

Only the three region cells of each palette row change. The ambient cell keeps the natural
color, so the ambient light stays natural and only the accents get stronger. There are no
hue bins and no winner-takes-all switching. The blend is continuous in `q`, which keeps a
moving hue boundary smooth. Opposing hues lower `k` and cancel the boost on their own.

**Dark guard.** The handoff noted that the prototype guard still lifted dark scenes, so
it was rebuilt. A boost may raise the peak above the **natural** region peak only by
`allowance = max(sat01((meanV − 18)/55), sat01((p − 0.10)/0.20))`. RGB is scaled uniformly
to stay within that limit. The allowance is near 0 in a dark frame with a few small lights,
so shadows do not rise. It grows to 1 as the frame brightens or the accents cover more of
it, so a large bright object keeps its color.

**Shadow depth (`shadow_depth`).** Ratio-preserving tone curve on the screen-derived light:

- `T = 255 · ((P − 12)/243)^1.45`, with `T = 0` for `P ≤ 12`;
- `P_out = P + s·(T − P)`, then every channel is multiplied by `P_out / P`.

Here `P` is the channel peak and `s` is the slider. Hue and saturation are kept, black
stays black and 255 stays 255. The curve runs before brightness/saturation adjustment,
temporal smoothing and event overlays. It applies to the device lookup and to screen-sourced
emitters only. Static colors, events and Manual Override are not affected.

The constants (`VIBRANCE_GAIN 0.72`, `COVERAGE_FLOOR 0.018`, `COVERAGE_RANGE 0.16`,
`DARK_VALUE_FLOOR 18`, `DARK_VALUE_RANGE 55`, `SUPPORT_FLOOR 0.10`, `SUPPORT_RANGE 0.20`,
`SHADOW_THRESHOLD 12`, `SHADOW_POWER 1.45`) are the research starting values plus the new
guard. A LUT for the shadow curve was not added, because the measured cost is a few
microseconds (see Performance).

## Live update path

- `Engine::ensure_accents` runs before each lighting render. When vibrance becomes
  non-zero on an unchanged capture, the source re-analyzes the buffer it already holds
  (`previous`) once and bumps the palette generation. Capture is not restarted.
- `PaletteInput` carries `accents` and `vibrance`. Its revision `(generation, vibrance bits)`
  drives `refresh_palette` and `field_due`, so Physical, Cone and Directional (sphere) plans
  all refresh. `PlanKey`, signatures and baked weights do not depend on the sliders, so a
  slider move never triggers a bake.
- `BaseKey` includes both values, so the base frame changes when a slider moves even if
  the screen is static.
- Calibration Mode uses the same path: its patterns are analyzed with accents and react to
  the sliders live.

## Verification

| Check | Result |
| --- | --- |
| `cargo test --locked --workspace` (Linux) | 158 passed, 0 failed, 1 ignored (BlueZ read-only); `docs/results/color-enhancement/tests-linux.txt` |
| `tools/check-reference-vectors.sh` | 53 cases, fixture matches the reference |
| `cargo fmt --check`; strict clippy (`-D warnings`, all targets/features), Linux and `x86_64-pc-windows-msvc` | Clean |
| Windows test executables under Proton 11 (cross-compiled) | 153 passed, 0 failed; `tests-windows-proton.txt` |
| Physical LunaLight A/B with the user | Approved; user kept 100 % / 100 % |

New tests:

- `enhance.rs` unit tests: identity at 0, neutral stays neutral, coherent vs opposing hues,
  sparse dark scene not lifted, shadow ratios/black/white/monotonic.
- Sampler: the accent pass keeps the natural colors and sample membership.
- Engine tests (`tests/engine.rs`):
  - vibrance changes live on an unchanged capture with no extra bake or device restart,
    and 0 restores the exact frame (Physical, Cone, Directional);
  - neutral scenes stay neutral at 100 %;
  - dark scenes are not lifted: shadow points with peak < 48 rise at most 1 code, highlight
    points stay within −2/+8;
  - Shadow depth deepens dark light and keeps full scale;
  - events and Manual Override keep their exact colors;
  - events expire to the current enhanced base;
  - Static and Events-only do no sampling work;
  - calibration follows the sliders live.
- Config validation rejects out-of-range values; legacy configurations load with 0 / 0.

## Integrated rerun of the research scenes

`cargo run --release -p screenglow-core --example color_enhancement` reruns the six research
scenes through the production sampler, enhancer and Physical projection. Output:
`docs/results/color-enhancement/integrated/` (`points.csv`, `motion.csv`, `timing.csv`).

| Scene (centre tap) | Natural | Vibrance 100 % | Shadow 100 % | Both 100 % |
| --- | --- | --- | --- | --- |
| White + small red | `#F37172`, sat 0.537 | `#F33B3D`, sat 0.755 | `#ED6E6F` | `#EC3A3C`, sat 0.755 |
| Gray + blue/green | `#1A8894` | `#198993` (max sat 0.822 → 0.868) | `#14656E` | `#12656D` |
| Black + bright lights | `#111111` | `#111111` (not lifted) | `#010101` | `#010101` |
| Pastels | `#D9E6D6` | unchanged | `#CDDACB` | `#CDDACB` |
| Competing hues | `#5F6484` | unchanged (hues cancel) | `#42465B` | `#42465B` |
| Neutral ramp | `#848484`, sat 0 | sat 0 | `#5B5B5B`, sat 0 | sat 0 |

- The prototype reached 0.763 saturation on red-on-white; production reaches 0.755.
- The prototype's dark-scene problem is gone: `#2D2D29` in the prototype, `#111111` here.
- Moving hue boundary, largest adjacent-frame change in one channel: 10 natural, 10 at
  vibrance 100 %, 11 at shadow 100 %, 12 at both. The research result for Selective
  Accents was 12, and 200 for a hard dominant hue.

## Performance

Release build on the same machine, 128×72.

| Measurement | Natural | Enhanced (100 % / 100 %) |
| --- | --- | --- |
| Sampling + nine baked taps (integrated example) | 12.2 µs | 16.1–16.4 µs (prototype: 31.9 µs) |
| Changed-frame sampling (`cargo bench -p screenglow-core`) | 0.0127 ms | 0.0158 ms |
| Spatial render, 50 devices | 0.0203 ms | 0.0457 ms |
| Spatial render, 50 devices + 32 emitters, 128×64 sphere | 0.0764 ms | 0.1079 ms |
| Allocations per frame | 0 | 0 |
| Bakes on slider change | — | 0 |

Full tables: `bench-core-physical-natural.txt` and `bench-core-physical-enhanced.txt`
(`SCREENGLOW_BENCH_ENHANCE=1 cargo bench -p screenglow-core`). The increase is a few
microseconds at 30–60 Hz. Capture, BLE scheduling (20 writes/s) and the GUI are unchanged.

## Capture size experiment (128×72 vs 256×144 vs 512×288)

`crates/screenglow-platform/examples/capture_size.rs` runs two experiments. The capture
size was made a parameter for it: `X11Display::open_with_size`. `open()` still uses 128×72,
and the app has no size option.

- `quality`: paints full-resolution 3440×1440 scenes on a private Xvfb root and captures
  them through XRender at each size. Two variants are measured. *native* samples the
  larger buffer directly. *box* averages it back to 128×72 on the CPU, which separates
  capture size from sampling density. Scenes: small red objects (12/24/48/96 px, aligned
  to the 128×72 grid and offset), 2 % red on white, dark with 24 px lights, neutral gray.
- `timing`: repeated XRender captures of a real output plus sampling, with allocation
  counting.

Quality (`capture-size/xvfb/quality.csv`, centre tap saturation, natural / vibrance 100 %):

| Scene | 128×72 | 256×144 | 512×288 |
| --- | --- | --- | --- |
| 12–48 px red on gray | 0.054 if aligned, 0 if offset (aliasing) | 0.001–0.053, position-stable | 0.003–0.066, position-stable |
| 96 px red on gray | 0.147–0.187 / 0.229–0.312 | 0.220 / 0.376 | 0.199 / 0.337 |
| 2 % red on white | 0.045 / 0.065 | 0.049 / 0.077 | 0.048 / 0.075 |
| Dark + lights, neutral gray | unchanged (≤ 0.009) | unchanged | unchanged |

Timing (median capture ms; Xvfb / real NVIDIA DP-2 3440×1440):

| Size | RGB bytes | Capture | Sampling | Sampling with accents | Max rate (DP-2) | Allocated per capture |
| --- | --- | --- | --- | --- | --- | --- |
| 128×72 | 27,648 | 0.092 / 0.096 | 0.012 ms | 0.016 ms | 10,434 Hz | 75.8 KB |
| 256×144 | 110,592 | 0.349 / 0.636 | 0.048 ms | 0.063 ms | 1,573 Hz | 297 KB |
| 512×288 | 442,368 | 1.372 / 1.548 | 0.21 ms | 0.27 ms | 646 Hz | 1.18 MB |

**Decision: 128×72 stays the default.** Larger captures remove the aliasing of very small
objects, but those objects contribute almost nothing to the light (saturation ≤ 0.07). The
one visible gain, on 96 px objects, is about as large as moving the object by a few pixels.
The cost is 4–16× more capture and sampling time and readback bytes. Vibrance gives a
larger and controllable gain at 128×72. The Windows DXGI backend still captures only
128×72; the experiment covered Linux XRender only.

## Minimize to the system tray

Requested after the A/B session.

- **Settings → Window**:
  - **Minimize to the system tray** (on by default): minimizing hides the window to the tray.
  - **Close button hides to the tray** (off by default): the close button hides instead of
    quitting.
  - A hint shows whether a tray is available.
- The toolbar shows **To tray** when a tray is available.
- The tray icon toggles the window. Its menu has **Show/Hide ScreenGlow**,
  **Start/Stop lighting** and **Quit ScreenGlow**. The tooltip shows whether lighting is on.
  Lighting and devices keep running while the window is hidden.
- `screenglow --tray` starts hidden in the tray.
- Without a tray (no StatusNotifier watcher on Linux), minimizing works as before,
  `--tray` is ignored and the log says so. If the tray disappears while the window is
  hidden, the window is shown again.
- Implementation (`screenglow-app/src/tray.rs`):
  - Linux: `ksni` (StatusNotifierItem over D-Bus, pure Rust, no new system libraries).
    GNOME needs the AppIndicator extension; Ubuntu ships it.
  - Windows: `tray-icon` (no default features).
  - The procedural icon is also the window icon.
- Verified on a private Xvfb with the real session bus:
  - **To tray** hides the window;
  - D-Bus `Activate` restores it;
  - the menu layout and labels follow the state, and the menu items stop lighting, hide
    the window and quit;
  - quitting while hidden unregisters the icon;
  - `--tray` starts hidden;
  - without a watcher the window stays visible;
  - SIGTERM exits cleanly.

  The user's GNOME session has the watcher, and the build was run there.
- Windows: cross-compiled and clippy-clean. The tray was **not** verified on native
  Windows.

## Builds

| Artifact | SHA-256 |
| --- | --- |
| `dist/linux-x86_64/screenglow` | `bc10b7935c04883c51e8de21bdb1f248997fd1ea2220853351239584178a291d` |
| `dist/linux-x86_64/screenglow-cli` | `95fbbde51677a054ff5b94af4ba3cc3706695a87c4556fb73549e7f45921b8ec` |
| `dist/windows-x86_64/screenglow.exe` (GUI subsystem 2) | `7fbd04371454fcf75f708a9a13e7a742d6f20e2137e5511b5ef7e341f12e9e0c` |
| `dist/windows-x86_64/screenglow-cli.exe` (console subsystem 3) | `47350c27040ad0fe52e2e19a6288ad7844df507cdd7f3c8eb6396beef7c51bb6` |
| `dist/windows-x86_64.zip` (also copied to `~/common/ScreenGlow-windows-x86_64.zip`) | `2be1a99ad26af30cff2054362205d0d13d24d6af0414f7c077b54c0943dad22e` |

The previous package is in `dist/previous-2026-12-12-1613/`.

Verification status by platform:

- **Linux:** native, tested, and checked physically with the LunaLight.
- **Windows:** cross-compiled with cargo-xwin. Unit and integration tests ran under Proton.
  The color controls and the tray still need a check on native Windows (see
  [USER_ACCEPTANCE_CHECKLIST.md](USER_ACCEPTANCE_CHECKLIST.md)).

## Not done / limits

- The default values were not changed (0 % / 0 %). The user's own configuration uses
  100 % / 100 %.
- No temporal confidence filter: the moving-boundary result did not need one.
- No capture-size option in the app. Windows DXGI is fixed at 128×72.
- SDR only. No HDR handling.
