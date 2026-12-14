# Physical Sampling Correction and Traditional Ambilight Separation

Branch `physical-sampling-correction` (from `sampling-audit` at `340d374`). Local signed commits only;
nothing merged or pushed. Artifacts: [`docs/results/physical-sampling-correction/`](../results/physical-sampling-correction/).

## Summary

- **The three regions were aggregated color anchors, not an internal grouping.** Before this change,
  every light point read only the palette: per band (at most 9), the brightness-weighted means of the
  left, center and right thirds, their ambient mean, and the same for the whole frame. That is 40
  numbers per frame.
- **What a point could see within a third was limited to that third's single mean.** Measured over
  129 lateral positions, the old sampler had **3** independent horizontal sampling profiles; the new
  one has **64**. Over 73 heights, the counts are **9** and **33**.
- **Physical sampling now uses the complete image with a continuous kernel per point.** The image is
  never cropped and no pixel is weighted by its content. The kernel is a window of a third of the
  width and one band in height. It is centered at `u = 0.5 + p/3` and slides continuously; it no
  longer blends two fixed regions.
- **The centered point is exactly centered.** It now reads `u = 0.5000` with a 50.0 % / 50.0 %
  left/right split; it read `0.5037` and 47.8 % / 52.2 % before. Dark content no longer moves it. In
  the 25 %-left-dark case the old sampler read `u = 0.6211`.
- **Traditional Ambilight is kept as an explicit model.** It is the reference prototype's sampler,
  with black-bar removal on by default and switchable. The bar crop is now steady: bars must persist
  before more of the image is cropped, and a crop is released at once.
- **The 53 reference vectors are unchanged.** They now explicitly describe the Traditional model.
  The new physical tests compare against an independent reference computed from pixel coordinates.
- **The cost is small in absolute terms.**
  - Spatial render for 50 devices × 18 points: 0.020 ms → 0.094 ms per frame.
  - Plan memory for those 900 points: 239 KB → 1.67 MB.
  - Changed-frame analysis: 0.011 ms → 0.018 ms.
  - The user's case (one 18-point bar): 0.0028 ms per frame.

## Legacy sampling architecture (before)

| Stage | Source | What it did |
| --- | --- | --- |
| Capture | `screenglow-platform/src/linux/x11.rs` | The whole output, scaled to 128×72 (unchanged; not the cause) |
| Analysis | `sampling.rs` `Sampler::analyze` | 64×36 samples (every second pixel and row, starting at 0). Dark lines at the edges trimmed per frame (≤ 18 on ≥ 95 % of a line, ≤ ¼ per end). Rows → ≤ 9 bands. Columns → thirds 22/21/21. Weight `0.25 + 0.75·max/255 + 1.5·(max−min)/255` per sample. Output: `LightingData`, 4 colors per band plus the whole frame |
| Palette | `LightingData::palette_into` | The 40 colors above, the only screen data after this point |
| Bake | `projection.rs` `bake_physical` | Per point: edge-third weight `side·(1−blur)`, center-third weight `(1−side)·(1−blur)`, band ambient `0.65·blur` (two bands interpolated), whole frame `0.35·blur` |
| Render | `spatial.rs` `render_devices` | `Σ weight × palette[index]`, then tone, vibrance (per region, on the palette), smoothing |

Answers to the inspection questions:
1. **Where the frame is divided:** in `Sampler::analyze`, before any geometry is known.
2. **Three colors per row:** yes, three independent colors per band (plus ambient), not per source row.
3. **Horizontal information afterwards:** none. Only `LightingData` reaches the plan.
4. **Fixed anchors:** yes. A point blends at most one outer third with the center third.
5. **Independent weights per point:** no. Each point gets its own blend weights over the 40 shared values.
6. **Two nearby points in one region:** they cannot see different sources there. Every point in the
   left third sees the same red/blue mix (measured: 0.5000 / 0.5000 / 0.5000, below).
7. **Continuity:** the centroid moves continuously, but by interpolation between three anchors. The
   response to an object inside a third does not change as the point moves.
8. **Direct and Virtual Physical:** identical; both used `bake_physical` over the same palette.
9. **Needed for traditional Ambilight:** yes. Left, center and right colors are its definition, and
   the reference vectors pin them.
10. **Reused without modification:**
    - capture;
    - the traditional sampler arithmetic;
    - the cone and directional bakes;
    - the compositor, devices, events and SGLP;
    - the geometry math of `bake_physical` (now shared through `physical_terms`).

Measured effective resolution (`spatial-resolution.csv`, depth 0.2, 16:9):

| Measure | Legacy | Physical |
| --- | ---: | ---: |
| Independent horizontal sampling profiles (129 positions) | 3 | 64 |
| Independent vertical sampling profiles (73 heights) | 9 | 33 |
| 1-px grating, black/white 0/200: mean read (true mean 100) | 200 (aliased: only even columns are read) | 100 |
| Grating modulation, period 16 / 32 / 64 / 128 px | 0.071 / 0.151 / 0.323 / 0.833 | 0.121 / 0.241 / 0.475 / 0.920 |

The source has 128×72 pixels. After the legacy analysis, horizontal spatial information was 3 values
per band; physical sampling keeps 64 cell columns and 36 cell rows.

## Corrected architecture

```text
Capture source (unchanged, 128×72 unmodified frame)
   │
   ├─ Physical surface sampling (SamplingModel::Physical, default)
   │     surface.rs  SurfaceSampler: exact 2×2 area means → 64×36 cells, row means,
   │                 region colors over exact thirds and bands; no crop, no content weights
   │     projection.rs bake_surface: per point, a box window KERNEL_WIDTH × 1 band,
   │                 fractional cell coverage, plus 0.65·blur rows and 0.35·blur whole frame
   │
   └─ Traditional Ambilight (SamplingModel::Ambilight)
         sampling.rs Sampler (reference arithmetic) with Crop::Stable (black bars on, default)
         or Crop::Off; projections read the 40-color palette as before
   │
   └─ Spatial plan (baked once) → render Σ taps × palette → compositor (unchanged)
```

- **Settings** (`model.rs`):
  - `sampling: SamplingModel` (`Physical` default, `Ambilight`);
  - `black_bars: bool` (default `true`, Traditional only).
  - The projection choice stays independent: Physical sampling + Physical projection uses continuous
    kernels. The cone and directional projections read region colors computed from the complete
    surface (no crop, exact thirds, area means).
- **Engine** (`engine.rs` `Analysis`):
  - Each source analyzes its held, unmodified frame under the configured policy.
  - Changing the policy re-analyzes that frame (no new capture) and rebakes once, because the
    sampling model is in the plan signature.
  - Black-bar analysis never runs for Physical sampling.
  - `EngineView::sampling` publishes the traditional crop only, and only when it changes.
- **Plan** (`spatial.rs`):
  - Physical surface cells and rows are unpacked into the palette only for plans that read them.
  - `ScreenReader` applies Color Vibrance to a physical kernel as a whole, with the kernel's own
    accent statistics.
- **Diagnostics** (`sampling_map.rs` `from_surface_taps`): expands physical taps to exact per-pixel
  weights (see Sampling Visualization below).

The physical window is centered at `u_c = 0.5 + clamp(p, −1, 1)/3`, where `p = lateral / (spread ×
(1 + 0.22 |depth|))`, the same `p` the old blend used. It spans `u_c ± 1/6`, so at `p = 0, ±1` it
covers exactly the former center and outer thirds; between them it slides. Vertically it spans one
band (1/9 of the height) centered at the point's image row `0.5 − (z − display z)/height`, kept on the
image. `blur = 0.45·d/(d+4)` with distance `d` in half display widths.

## Traditional Ambilight behavior

- Black-bar removal is on by default and switchable: *Settings → Advanced → Screen sampling: Traditional
  Ambilight → Black bars: Detect and ignore automatically*.
- **Edge-only.** Bars are found by the reference rule: lines contiguous from an image edge, dark on
  ≥ 95 % of their samples (max channel ≤ 18), at most a quarter of the lines per end. Internal dark
  regions are never removed (`traditional_ambilight_crops_only_black_bars_at_the_edges`).
- **Stability (`Crop::Stable`).**
  - Less cropping applies at once, so content is never hidden.
  - More cropping needs the same detection on 15 consecutive analyzed frames.
  - A frame with no lit sample keeps the established rectangle, and stays black because all its
    pixels are black.
  - Brief dark scenes, fades and subtitles in the bars therefore do not make the rectangle flicker
    (`steady_crop_waits_for_persistent_bars_and_releases_at_once`).
- **Limitations.**
  - A dark application panel at the screen edge looks exactly like a bar; this is why the physical
    model never crops.
  - Bars that appear while the screen is static are confirmed only once the content changes.

## Physical sampling behavior and content invariance

- The plan is baked without any frame, and the engine never rebakes for content
  (`frame_content_never_rebakes_physical_plans`).
- For 12 frames — uniform white and black, left 2/10/25 % black, right 25 % black, bars,
  borders, internal black, bright object in the dark, dark object in the bright, gradient — the
  rendered color equals the frozen map applied to the frame (`frame_content_never_changes_the_physical_sampling`).
- Black keeps its weight: a centered point over a left-black/right-200 frame reads exactly 100
  (`black_is_light_with_its_full_geometric_weight`). Blackening the left quarter lowers the color by
  exactly the left quarter's weight × 180.
- Vibrance, Shadow Depth, brightness, smoothing, saturation and the black-bar setting never change the
  weights (`color_controls_never_change_the_sampling_weights`).
- Native SGLP plans are untouched: they bake field taps without a screen, and the SGLP engine matrix
  tests pass.

## Comparison table

Centered point, 21:9 display, depth 1 half width, content `#826E5A` (`comparison.csv`). **Legacy
physical** is the Physical projection over the old reference-cropped palette, which is also what
**Traditional Ambilight** does with black bars on for a single frame.

| Case | Legacy physical u | Corrected physical u | Traditional u (bars on / off) | Legacy crop (L/R/T/B px) | Center color legacy → corrected |
| --- | ---: | ---: | ---: | --- | --- |
| Uniform screen | 0.5037 | 0.5000 | 0.5037 / 0.5037 | none | #826E5A → #826E5A |
| Left 2 % dark | 0.5193 | 0.5000 | 0.5193 / 0.5040 | 4/0/0/0 | #826E5A → #826E5A |
| Left 10 % dark | 0.5508 | 0.5000 | 0.5508 / 0.5047 | 14/0/0/0 | #826E5A → #816D59 |
| Left 25 % dark | 0.6211 | 0.5000 | 0.6211 / 0.5052 | 32/0/0/0 | #826E5A → #7F6C58 |
| Right 25 % dark | 0.3711 | 0.5000 | 0.3711 / 0.5023 | 0/32/0/0 | #826E5A → #7F6C58 |
| Black outer borders | 0.5037 | 0.5000 | 0.5037 / 0.5037 | 12/12/8/8 | #826E5A → #7F6C58 |
| Internal black region | 0.5035 | 0.5000 | 0.5035 / 0.5035 | none | #090706 → #080706 |
| Two colored objects in one former region | 0.5037 | 0.5000 | 0.5037 / 0.5037 | none | #201E20 → #1F1E1F |

**Invalidations.** In all cases the plan is not rebaked. In the legacy model, though, the crop
silently moved the sampled pixels (the u column). In the physical model nothing moves; only the colors
follow the content: dark areas darken the light by exactly their weight. Traditional u with bars off
still varies slightly, because the traditional sampler weights bright pixels up.

Two objects inside the former left third — red at u 0.02–0.08, blue at u 0.26–0.31, dim field 30 —
read by points whose windows are centered inside that third (`former-region-points.csv`):

| Window center u | Traditional red share | Physical red share |
| ---: | ---: | ---: |
| 0.170 | 0.500 | 0.500 (both objects in the window) |
| 0.233 | 0.500 | 0.194 |
| 0.300 | 0.500 | 0.030 (blue only) |

## Before and after: center, symmetry, movement

| Measure | Before | After (physical) |
| --- | --- | --- |
| Centered point u | 0.5037 (+0.37 %, +13 px on 3440) | 0.5000 (exact; tests: within 1e‑9 at 4 frame sizes incl. odd 127×71, 2 aspects, 3 depths, 3 heights) |
| Left / right weight | 47.8 % / 52.2 % | 50.0 % / 50.0 % |
| Mirrored pairs u(−s)+u(+s)−1 | +0.0011…+0.0069 | pixel-by-pixel mirror within 1e‑12 (even and odd frames) |
| Center with left 25 % dark | 0.6211 | 0.5000 |
| 65-position sweep, centroid step | 0.0079…0.0096 | 0.0079…0.0096, smooth (ratio < 1.5, no jumps at the former thirds) |

Heatmaps:
- `heatmap-physical-s{-0.7,+0,+0.7}.svg` and `heatmap-legacy-s{…}.svg`;
- `heatmap-physical-former-left-third-p{-0.99,-0.6}.svg`;
- `heatmap-physical-bar18-{sum,point5}.svg`.

Response curves:
- `impulse-response-horizontal.svg` and `impulse-response-vertical.svg`, with data in
  `impulse-response.csv`;
- `fine-movement-centroid.svg` and `fine-movement-two-objects.svg`, with data in `fine-movement.csv`.

Runtime responses equal the baked weights to 1e‑9 for five lateral positions, both stripe directions,
three depths and two spreads (`moving_stripes_reproduce_the_baked_weights_and_follow_the_point`).

## Configuration migration

- No format bump (format 3); the two fields are new and default when missing.
- **Existing configurations, including the user's:**
  - `sampling` becomes `Physical` and `black_bars` becomes `true`.
  - Room geometry, device positions, pixel layouts, addressing, displays, the projection choice,
    source selection and power state are untouched.
  - The file is rewritten only when the application next saves settings.
- The migration parity test asserts exactly these two added values.
- Traditional Ambilight is chosen explicitly in *Settings → Advanced → Screen sampling*. Captured
  screens can be sampled physically; the source setting (display, window, pattern) is independent of
  the model.

## Reference vector compatibility

- **Preserved.** All 53 fixtures and expected outputs are unchanged (fixture SHA-256 `3764efcb…`,
  `tools/check-reference-vectors.sh` passes).
- **Scoped explicitly to Traditional Ambilight:**
  - `tests/parity.rs` (the reference harness sets `sampling = Ambilight`);
  - `tests/physical_projection.rs` (the Physical projection over the traditional palette);
  - `tests/sampling_symmetry.rs` (the audit's legacy measurements);
  - the two engine tests that rely on brightness weighting or cropping;
  - the audit example (its regenerated results are byte-identical).
- **New physical reference.** `tests/physical_sampling.rs` (16 tests) checks properties of the model
  itself:
  - exact center and pixel-by-pixel mirror symmetry for even and odd frames;
  - content invariance;
  - runtime equal to the baked weights;
  - spatial discrimination inside a former region;
  - geometry and layout independence.

  `production_weights_match_the_model_definition` compares production weights with `reference_weights`,
  an independent computation from pixel coordinates and the documented formulas. It matches at cell
  resolution within 1e‑12 for even frames, and by moments for odd frames.
- **Intentional differences from legacy output** (Physical sampling only):
  - no crop;
  - area means instead of brightness-weighted means, so mixed content gives less vivid natural
    colors; Color Vibrance remains the enhancement;
  - continuous windows;
  - exact thirds for region colors.

## Color processing boundaries

- **Brightness weighting.** The traditional sampler's brightness/saturation weighting is
  content-dependent geometric weighting: it moved the effective sampling toward bright pixels. The
  physical path does not use it.
- **Color Vibrance** remains a post-sampling enhancement with the documented accent rule. For physical
  kernels it is evaluated on the kernel's own accent statistics, gathered per cell from all pixels.
- **Shadow Depth, brightness and smoothing** are unchanged.
- **Documented consequence.** Physical natural colors near a small bright object are honest area
  means, darker than the old weighted means. The dark guard then allows a partial accent lift where
  the kernel's mean peak is above its floor (example: natural peak 35 → 67). The old test
  "dark scenes are not lifted" is scoped to Traditional. Physical kernels without accent voters (black
  or neutral) are never changed.

## Sampling Visualization

*Settings → Diagnostics → Sampling visualization* (collapsed by default).

- **Selectors:** light, display, mode (Direct / Virtual), sampling (Physical / Traditional; a model
  other than the configured one is marked "preview only"), all points or one point, and a comparison
  point.
- **Physical view:**
  - the complete surface with exact production weights (`SamplingMap::from_surface_taps`);
  - display-center crosshair, weighted centroid, compared point's centroid, strongest sample and
    weighted bounds;
  - point index and room position;
  - centroid u/v with % of width and display pixels;
  - left/right and middle-third shares;
  - Δu/Δv and the shared weight against the compared point (it shows whether two points inside a
    former region really differ);
  - capture source, projection, and source/grid dimensions.

  No region boundaries are drawn.
- **Traditional view:** the live crop rectangle, the shaded removed bands, the actual third
  boundaries, the black-bar setting and the crop sizes.
- **Cost:** it rebuilds only when the selection, the room or the traditional crop changes (3 rebuilds
  in the test session); nothing is captured for it. The room plan and the side view also locate
  physical kernels by their cells.

## Automated tests

| Suite | Result |
| --- | --- |
| `cargo fmt --check`, strict Clippy Linux and Windows target (`cargo xwin`) | clean |
| Workspace tests (Linux) | **312 passed, 0 failed, 3 ignored** |
| `physical_sampling.rs` (new) | 16 passed |
| `engine.rs` (incl. content never rebakes, physical publishes no crop, traditional steady crop) | 34 passed |
| Legacy-scoped suites: `sampling_symmetry` 17, `physical_projection` 16, `parity` 15, `reference_tests` 11 | passed |
| Surface unit tests (coverage symmetry, 2×2 = general resampling, area means), app `sampling_ui` 3 | passed |
| Python reference vectors | 53 match |
| Windows target under Proton 11 (Wine, not native): core lib 65, `physical_sampling` 16, `engine` 34, `sampling_symmetry` 17, `physical_projection` 16, `parity` 15, `reference_tests` 11, `glow_events` 7, `sglp_engine_matrix` 7, `sglp_vectors` 1 | all passed ([log](../results/physical-sampling-correction/tests-windows-proton.txt)) |
| Headless 5 s engine run of the packaged builds (Linux; Windows under Proton) | exit 0 / exit 0 ([smoke](../results/physical-sampling-correction/smoke.txt)) |

## Performance

Identical synthetic scenes and frames; before = `340d374`, built separately
([`bench-before-after.txt`](../results/physical-sampling-correction/bench-before-after.txt)).
Spatial render is the median ms per frame.

| Scene | Before (Physical projection, old palette) | After, Traditional | After, Physical surface |
| --- | ---: | ---: | ---: |
| Changed-frame analysis | 0.0120 | 0.0115 | 0.0189 |
| 1 device × 18 points | 0.0005 | 0.0005 | 0.0028 |
| 50 devices × 18 points | 0.0205 | 0.0209 | 0.0938 |
| 50 devices + 32 emitters, field 128×64, 60 Hz | 0.0818 | 0.0767 | 0.1615 |
| 50 devices, Vibrance and Shadow Depth 100 % | 0.0458 | — | 0.2361 |
| Bake, 50 devices | 0.181 ms | 0.180 ms | 0.742 ms |
| Plan memory, 50 devices | 238.9 KiB | 238.9 KiB | 1673.7 KiB |
| Cone/sphere models, 50 devices (render) | 0.0205 | — | 0.0230 |

- **Taps per point:** 5 before, 116 after (a 22×5-cell window plus rows and the whole frame).
- **Sampled source values per changed frame:** 2304 of 9216 before; all 9216 into 2304 cells after.
- **Accent analysis:** 0.0155 → 0.0453 ms per changed frame, because every pixel is now counted.
- **Allocations per frame:** 0 in every scene.
- **In the application** (private Xvfb, software OpenGL; details in
  [`app-measurements.txt`](../results/physical-sampling-correction/app-measurements.txt)):
  - **Physical:** 2.0 % process CPU, about 127 MB RSS.
  - **Traditional:** 3.3 % with black bars off, 8–15 % with black bars on. Here the captured screen
    shows ScreenGlow's own changing window, which the cropped, brightness-weighted sampler
    amplifies into constant recomposition.
  - **Visualization:** 1.8 % closed, 5.4 % open; the difference is software drawing of the panel,
    not rebuilds.

The work stays in the bake, and the hot path does no geometry. If the cost ever matters, a further
step would be row prefix sums. A window over contiguous cells then needs a few lookups per row instead
of a tap per cell.

## Development builds

| Artifact | SHA-256 |
| --- | --- |
| `dist/physical-sampling/ScreenGlow-0.1.0-linux-x86_64.zip` | see [BUILD_MANIFEST.md](DEVELOPMENT_BUILD_MANIFEST.md) |
| `dist/physical-sampling/ScreenGlow-0.1.0-windows-x86_64.zip` | see [BUILD_MANIFEST.md](DEVELOPMENT_BUILD_MANIFEST.md) |
| `dist/physical-sampling-linux-x86_64/`, `dist/physical-sampling-windows-x86_64/` | unpacked, with `SHA256SUMS` |

The builds were made from commit `a8723e7` with `tools/package-release.sh --prerelease`, unsigned.
The existing `dist/linux-x86_64`, `dist/windows-x86_64` and all backups are unchanged. Nothing was
copied to `~/common`, and the user's application was not replaced.

## Hardware acceptance (LunaLight) — pending

ScreenGlow was not running when the tests ended. Nothing was sent to the lamp, and the real
configuration was not modified. Procedure with the actual room (LunaLight centered in front of DP‑2,
18 points):

1. Run the development build with the usual profile, or keep the installed build; the new settings
   default to Physical sampling.
2. *Settings → Diagnostics → Sampling visualization*, LunaLight, DP‑2, all points. Expect u 0.500,
   left/right 50/50 and "Physical surface … no crop".
3. **Centered sampling:** show a uniform neutral gray full screen on DP‑2. All 18 points should show
   the same gray. Turn off *Follow the mouse* for the test and back on afterwards.
4. **Left/right:** show `docs/results/sampling-audit/frame-red-blue.png`, then `frame-blue-red.png`,
   full screen. Each should give an even purple (red share 0.50); they are mirror images.
5. **Fine movement inside a former region:** in the visualization, select point 9, compare with point
   10, then switch Sampling to Traditional (preview only). Physical windows differ by the points'
   positions, traditional points share region colors. For the lamp itself, move a narrow white
   vertical bar (an image viewer or *Calibrate → Moving color marker*) slowly across the left third.
   The lamp should brighten and fade smoothly as the bar passes its window, not jump at the thirds.
6. **Physical vs Traditional, black region:** open a near-black window over the left quarter.
   - In Physical, the lamp gets slightly dimmer and the centroid stays at 0.500.
   - Switch to Traditional Ambilight with black bars on and play anything for about half a second:
     the visualization shows the crop, the centroid moves right, and the lamp color takes the right
     side's content.
7. **Black bars in Traditional:** play a letterboxed or pillarboxed video. The bars should be shaded
   as removed after about 0.5 s of playback, and the lamp should take the picture's colors. Turn
   *Black bars* off: the bars count again and the light darkens.
8. **All 18 points:** use *Calibrate → Smooth vertical gradient* with *Send calibration colors to the
   lights*. The points should follow the gradient bottom to top; points below the display edge share
   the bottom band.
9. Switch the model back as preferred.

ScreenGlow's transmitted RGB values are not optical measurements; the lamp's light should be judged
by eye.

## Remaining limitations

- The cone and directional projections still read region colors (thirds per band), as defined by the
  reference. Under Physical sampling those regions come from the complete, uncropped surface with
  exact thirds. Only the Physical projection, the default, has continuous kernels.
- The physical window keeps the legacy footprint (a third of the width, one ninth of the height), so
  points closer than a cell (1/64 width) or with heavily overlapping windows still read similar
  colors. The kernel width is a design constant, not a user setting.
- Traditional steady crop needs changing content to confirm new bars.
- Native Windows and the physical lamp are not verified. Proton results are not native acceptance.
- In the Xvfb tests egui drew the window at 75 % width (software OpenGL without a window manager);
  interaction used scaled coordinates.
