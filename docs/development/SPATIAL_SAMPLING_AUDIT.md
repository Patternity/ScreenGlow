# Spatial Sampling Accuracy Audit

Branch `sampling-audit` (from `update-system` at `2420324`). Local commits only; nothing merged or pushed.

## Summary

- **No large systematic horizontal bias exists in the sampling geometry.** A centered light samples
  the display center to within half a capture pixel. Mirrored positions give mirrored distributions.
  The sampling region moves continuously and monotonically with the light. This holds in Direct
  mode, in Virtual mode, at every tested resolution and aspect ratio, and through the real X11
  capture path.
- **A small fixed rightward offset is reproducible: +0.37 % of the display width.** On the
  3440-pixel ultrawide panel that is about 13 pixels. It comes from the reference sampler, which
  reads every second capture pixel and splits the 64 sampled columns 22/21/21 into thirds. The
  centered point therefore reads 10 sampled columns left of the center and 11 to the right: 47.8 %
  of its weight comes from the left half and 52.2 % from the right. The offset is far below
  anything visible on a lamp.
- **A much larger, content-dependent displacement is also reproducible.** It comes from the
  sampler's dark-border trimming, which is reference behavior meant for letterbox and pillarbox
  bars. When the left side of the screen is very dark (channels ≤ 18 over ≥ 95 % of a column), up
  to a quarter of the columns there are dropped. Every third then moves right, by +1.9 % to +12 %
  of the width. A configuration effect can look the same: with Follow Cursor on, the lamp reads
  the right-hand monitor whenever the cursor is on it. These are the likely origins of what the
  user perceived.
- **No production correction was applied.** The geometry has no defect to fix. Changing the trim
  would change the reference algorithm and its 53 golden vectors, so it needs the owner's decision
  (see Remaining limitations).
- **The weights can now be inspected in ScreenGlow:** *Settings → Diagnostics → Sampling
  visualization*.

## Original observation

The user observed that the effective screen sampling region appears to be displaced toward the right
edge of the monitor. This audit treated that as an observation to reproduce, not as an established
cause.

## Coordinate conventions (as implemented)

| Quantity | Convention | Source |
| --- | --- | --- |
| Room plan | `x` right, `y` forward (into the room), `z` up; meters | `model.rs` |
| Display position | `Screen.x/y` is the **center** of the display; the room editor draws it centered | `model.rs`, `room.rs` |
| Display axes | `right = (cos r, sin r)`, `forward = (−right.y, right.x)`; rotation 0 → right = +x, faces +y | `Screen::axes` |
| Capture frame | 128×72 RGB, the whole selected output scaled without keeping the aspect ratio | `CAPTURE_WIDTH/HEIGHT`, `x11.rs` |
| Image coordinates | `u = (x + 0.5) / 128` (0 left … 1 right), `v = (y + 0.5) / 72` (0 top … 1 bottom) | `sampling_map.rs` |
| Palette | Row 0 = whole frame, rows 1…9 = horizontal bands; each row is left / center / right / ambient | `sampling.rs` |

## Sampling pipeline (actual)

1. **Capture** (`screenglow-platform/src/linux/x11.rs`). XRender composites the RandR CRTC rectangle
   of the selected output into a 128×72 offscreen picture with a bilinear filter. The transform is
   `[W/128, 0, x0; 0, H/72, y0]`, so destination pixel `i` samples source `(i + 0.5)·W/128 + x0`,
   the center of its block. The desktop offset `x0, y0` only selects the region.
2. **Sampler** (`screenglow-core/src/sampling.rs`, ported from the Python reference). The sampler:
   - reads every second pixel of every second row, starting at (0, 0): 64×36 samples;
   - trims dark borders, where a sample line is dark when ≤ 1/20 of its samples have a channel above
     18, removing at most 1/4 of the lines per end;
   - splits rows into up to 9 bands (`band = y·bands/rows`) and columns into thirds
     (`section = min(x·3/columns, 2)`);
   - weights every sample by `0.25 + 0.75·max/255 + 1.5·(max − min)/255`;
   - stores the weighted mean color per band and section, plus ambient (the mean of the three
     sections) and the whole frame.
3. **Bake** (`projection.rs`, `spatial.rs`). In the default **Physical** model, each light point
   gets palette taps once per geometry change. The edge weight is `side·(1 − blur)` and the center
   weight `(1 − side)·(1 − blur)`, where `side = min(|lateral|/(spread·widening), 1)`. Ambient
   gets `0.65·blur` per band and `0.35·blur` comes from the whole frame. Rows follow the point's
   height. **Directional** cells are cone lookups of virtual points.
4. **Composition** (`spatial.rs`, `engine.rs`). Each frame only reads palette colors through the
   baked taps. Tone, Selective Accents and Shadow Depth operate per region, never across sections.
5. **Diagnostics** (new, `sampling_map.rs`). `SamplingMap::from_taps` expands one point's baked taps
   over the sampler's exact pixel grouping (`SampleLayout`). The result is the weight each capture
   pixel has in that point's color. A unit test checks it against the palette arithmetic to 1e‑9.

## Reproduction status

| Hypothesis | Status | Evidence |
| --- | --- | --- |
| Capture maps the output asymmetrically | **Not reproduced** | Root-painting probe on a private Xvfb at 8 resolutions: block centers within ±1 display px, which is the 8-bit resolution of the probe code (`capture-mapping.csv`) |
| Sampler thirds or stride are biased | **Reproduced, +0.37 % of width** | 22/21/21 split of 64 even columns; centered point reads 47.8 % left / 52.2 % right |
| Projection, axes or center convention are biased | **Not reproduced** | Mirror, continuity, rotation and offset tests (below) |
| Direct and Virtual differ | **Not reproduced** | Identical taps and colors in Virtual (Physical projection); the directional field gives the same center |
| Aspect ratio or resolution matters | **Not reproduced** | Identical centroids at 7 resolutions (capture is resolution-independent) |
| Dark content shifts the region | **Reproduced, up to +12 %** | Border trimming (`trimming.csv`, test `black_borders_on_one_side_shift_the_sampled_region`) |
| Follow Cursor makes the lamp read the right monitor | **Reproduced (configuration)** | In the user's room copy, the lamp reads HDMI‑0 at u = 0.366 when HDMI‑0 is active |

## Baseline measurements

Reference scene: a 16:9 display of width 1.6 at the origin, center height 1.2. A Single Point light
sits one half-width in front of it at the display's center height. Neutral color stages (saturation
1, no vibrance, shadow or smoothing) and uniform content (`[200, 100, 100]`). Shares are fractions of
the point's total sampling weight; ±s is the lateral offset in half-widths.

### Left, center and right positions

| Light position | Centroid u | Offset from display center | On a 3440 px panel | Left / right half | Middle third | Directional field 64: u |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Left (s = −0.7) | 0.3887 | −11.13 % | −383 px | 65.7 % / 34.3 % | 58.8 % | 0.3017 |
| Center (s = 0) | 0.5037 | **+0.37 %** | **+13 px** | 47.8 % / 52.2 % | 94.0 % | 0.5034 |
| Right (s = +0.7) | 0.6159 | +11.59 % | +399 px | 31.5 % / 68.5 % | 58.8 % | 0.7005 |

The center row is the quantization offset. Around it, the left and right positions are symmetric
(0.1150 vs 0.1122). Their middle-third shares and total weights are identical.

### Horizontal centroid accuracy

- Centered point: |u − 0.5| = 0.0037, below half a capture pixel (1/256 = 0.0039), at every height
  (test `a_centered_point_samples_the_center_at_every_height`). The decomposition:
  - the center third spans capture pixels 44…84, centroid 64.5/128 = 0.5039;
  - the sampled grid as a whole (ambient and whole-frame terms) has centroid 63.5/128 = 0.4961;
  - the result is +0.37 %, which shrinks to +0.34 % at depth 3 as the ambient share grows.
- Sweep from s = −1.4 to +1.4 in 281 steps: the centroid is strictly monotonic, with every step
  below 0.005 (`horizontal_displacement_moves_the_centroid_monotonically_and_continuously`).
- Moving one-column stripe: the runtime response equals the baked map's column profile to 1e‑9 at
  s = −0.8, 0 and +0.8. Their centroids are 0.373, 0.504 and 0.631 (`stripe-response.csv`,
  `stripe-response.svg`).
- Color tests at the center:
  - red-left/blue-right reads red share 0.4776, and swapping the colors gives exactly 0.5224;
  - RGB thirds give red 3.0 %, green 94.0 %, blue 3.0 %, so both outer thirds count equally;
  - an equal-weight ramp reads 103.97 against the display-center level 103.5, half a pixel right.

  All values are in `colors.csv`.

### Vertical centroid accuracy

- A point at the display's center height reads v = 0.4931, half a capture pixel **up**. This is
  the same stride-2 effect: the sampled rows 0, 2, …, 70 have centroid 35.5/72.
- Mirrored heights give v sums of 1 ± 1/72
  (`vertical_sampling_follows_height_and_mirrors_about_the_display_center`).
- The user's 18-point vertical bar spans v = 0.923 (bottom point) … 0.063 (top point). The order
  matches its physical height.

### Mirror symmetry

There are 36 mirrored pairs: depth 0.25/1/3 half-widths × height 0.8/1.2/1.6 × s = 0.15/0.5/1/1.4
(`mirror.csv`). For each pair, u(−s) + u(+s) − 1 lies in **[+0.0011, +0.0069]**, with a mean of
+0.0044. That equals twice the +0.37 % center offset at most; a geometric asymmetry would show up
on top of it, and none does. Total weights are identical. Widths (σu) differ by at most 0.004. The
mirror tests also pass with colors swapped, gradients reversed, horizontal bars mirrored or
reversed, and angled bars at ±30°.

### Resolution and aspect ratio

The sampler always works on the 128×72 capture, so the display resolution changes nothing. These
resolutions give identical centroids, to six decimals:

- 1920×1080 and 2560×1440;
- 3440×1440 and 3840×2160;
- 5504×2304 (the user's DP-2 framebuffer at 1.6 scaling);
- 1080×1920 portrait;
- 1919×1079 (odd size).

Aspect ratio changes the room geometry only through `Screen.aspect` (`aspects.csv`,
`horizontal_accuracy_does_not_depend_on_the_display_aspect`).

The real capture path, root-painted on a private Xvfb with a column- or row-unique code, matched
the expected block centers within ±1 display pixel at all of the following (`capture-mapping.csv`):

- 1920×1080, 2560×1440 and 3440×1440;
- 3840×2160 and 5504×2304;
- 1080×1920;
- 1919×1079 and 3439×1439.

The −0.5 px mean at even scale factors is the probe's own 8-bit rounding of a 50/50 blend, not a
shift.

### Direct and Virtual modes

- Virtual mode with the Physical projection uses the same `bake_physical` as Direct. Taps and
  rendered colors are identical (`direct_and_virtual_paths_share_the_physical_projection`).
- The Virtual directional field is symmetric at widths 16, 32, 64 and 128. Its center reads
  u = 0.5034 at every width (`the_directional_field_is_symmetric_at_every_resolution`).
- Blend Room Displays averages per-display results with equal weight and adds no horizontal term.

### Multiple displays and window capture

- Each output is captured from its own CRTC rectangle; the desktop offset only selects the
  rectangle. The tests `display_position_and_rotation_do_not_bias_sampling` check:
  - rotations 0/90/180/270/37° and room offsets give mirrored, centered results relative to each
    display's own axes;
  - a light's mapping depends only on its position relative to the active display.
- The user's room was measured from a read-only copy of the configuration. The lamp is exactly
  centered on DP-2 (x = 3.026), 0.73 m in front.
  - With DP-2 active, all 18 points read u = 0.5037: the same +0.37 %, 47.8 % / 52.2 %.
  - With **HDMI‑0** active, they read u = 0.3663, the left part of HDMI‑0. HDMI‑0 stands to the
    right of the ultrawide and is turned 90°, and the configuration uses **Follow Cursor**. So the
    lamp shows the right-hand monitor's picture whenever the cursor is there, after the 0.35 s
    delay.
- With Active Window or Pinned Window capture, the 128×72 frame is the window, not the display.
  A light centered on the display then samples the window's center, which is off-center for a
  window on one side. The user's displays use physical display sources.

## Root cause

No geometric defect was found at any stage: capture, sampler grouping, projection, axes,
composition or UI mapping. Two mechanisms explain the observation:

1. **Quantization (always present, +0.37 % of width).** It is inherent to the reference sampler's
   stride-2 grid and integer thirds; 22/21/21 is already the partition closest to exact thirds.
   Any change alters the reference algorithm.
2. **Dark-border trimming (content-dependent, up to +12 %).** This is reference behavior. Measured
   centered-point readings on a 21:9 display (`trimming.csv`):

| Dark area (channels ≤ 18) | Capture columns trimmed (left / right) | Centered point u | Left / right half |
| --- | ---: | ---: | ---: |
| None | 0 / 0 | 0.5037 (+0.37 %) | 47.8 % / 52.2 % |
| 2 % strip at the left edge | 4 / 0 | 0.5193 (+1.9 %) | 43.3 % / 56.7 % |
| 5 % panel on the left | 6 / 0 | 0.5271 (+2.7 %) | 40.6 % / 59.4 % |
| 10 % panel on the left | 14 / 0 | 0.5508 (+5.1 %) | 32.7 % / 67.3 % |
| 25 % or more on the left | 32 / 0 (limit) | 0.6211 (+12.1 %) | 3.0 % / 97.0 % |
| 16:9 video pillarboxed on 21:9 | 16 / 16 | 0.4961 (−0.4 %) | 50.0 % / 50.0 % |

The user's desktop prefers a dark color scheme. The dock is at the bottom and auto-hides, so it is
not the cause; near-black application areas on the left of the ultrawide can be. A third,
configuration-dependent effect is the Follow Cursor switch to HDMI‑0 described above.

## Applied correction

**None to the sampling geometry.** The policy required a demonstrated defect at a specific stage;
there is none. No offset, ultrawide special case, wider kernel or extra smoothing was added. The 53
reference vectors are unchanged.

Behavior-preserving changes made for the diagnostics:

- `Sampler` exposes the grouping it used (`SampleLayout`), and `section`, `band` and
  `sample_weight` are shared with diagnostics (bit-identical, verified by parity and the vectors).
- The engine publishes the layout in `EngineView::sampling`, only when it changes and only while
  the window is visible.

## Before and after

The sampling geometry is unchanged, so the bias measurements are the same before and after. The
sampler change was benchmarked A/B against `2420324` with separate build directories, alternating
runs (`bench-sampler-ab.txt`):

| Changed-frame sampling, 128×72 | Median (5 runs) |
| --- | --- |
| Parent `2420324` | 0.0121 ms (one run 0.0128) |
| This branch | 0.0120 ms (one run 0.0126) |

An earlier A/B showed the branch up to 5 % slower. Both builds then shared one target directory
and the two copies of `screenglow-core` got the same artifact hash, so that comparison was invalid.
With separate build directories the remaining difference was a duplicated per-pixel
`max`/`min`, which is now removed (`b8cf5e5`).

## Heatmaps and response curves

All files are under `docs/results/sampling-audit/` and come from synthetic frames only:

- `heatmap-direct-s{-0.7,+0,+0.7}.svg` and `heatmap-field64-s{…}.svg`: per-pixel weights with the
  display-center crosshair, weighted centroid, peak sample and weighted bounds.
- `stripe-response.svg` / `.csv`: moving one-column stripe, runtime vs baked for left, center and
  right points.
- `centroids.csv`: Direct, Virtual Physical and directional fields 16/64/128 × 3 depths × 7
  positions.
- `mirror.csv`, `aspects.csv`, `colors.csv`, `trimming.csv`, `capture-mapping.csv`.
- `frame-*.png`: the synthetic test frames. `summary.txt` holds the console summary.
- The tools that produce them:
  - `cargo run --release -p screenglow-core --example sampling_audit -- OUT_DIR [CONFIG_COPY]`
  - `capture_mapping` (`SCREENGLOW_ALLOW_ROOT_PAINT=1`, private Xvfb only)

Measurements from the user's room are not committed; they live only in a scratch copy.

## In-app Sampling Visualization

Open it from *Settings → Diagnostics → Sampling visualization*; it is collapsed by default.

- **Selectors:**
  - Light (physical lights);
  - Display (any room display; the active one is marked);
  - Mode: Direct / Virtual (a preview-only override, labelled);
  - All points, or a single point by index.
- **Heatmap:** shown on a rectangle with the display's aspect ratio.
- **Overlays:**
  - display-center crosshair;
  - the sampler's actual third boundaries;
  - the kept region when dark borders are trimmed;
  - weighted centroid, strongest sample and weighted bounds.
- **Details:**
  - point index;
  - centroid u/v, with the offset in % of width and in display pixels;
  - left/right and middle-third shares, spread and bounds, max sample;
  - capture source (output, size and desktop position, or window/pattern);
  - projection and spread or field width;
  - sampler grid with the live trim;
  - rebuild time and count;
  - a pointer tooltip with the capture pixel, its band and section, and its weight share.
- **Cost model:**
  - the panel rebuilds only when the room revision, selection, point count or published layout
    changes;
  - it needs no capture and keeps no frame;
  - it uploads one 128×72 texture;
  - nothing is drawn outside the window.

  Weights assume uniform content; the hint explains the sampler's content weighting.

## Automated tests

| Suite | Result |
| --- | --- |
| `cargo fmt --check` | clean |
| Strict Clippy, Linux, `--workspace --all-targets -D warnings` | clean |
| Strict Clippy, Windows (`cargo xwin`, x86_64-pc-windows-msvc) | clean |
| Workspace tests (Linux) | **290 passed, 0 failed, 3 ignored** (293 listed) |
| `tests/sampling_symmetry.rs` (new) | 17 passed |
| `sampling_map` unit test (palette arithmetic, 1e‑9) | passed |
| `tests/engine.rs` incl. the new layout publishing test | 32 passed |
| `sampling_ui` unit tests (section edges, pointer mapping) | 2 passed |
| Python reference vectors (`tools/check-reference-vectors.sh`) | **53 match** (fixture `3764efcb…`) |
| Parity, physical projection, reference, SGLP vectors and engine matrix, glow events | passed (part of the workspace run) |

The symmetry suite covers the following:

- grid and thirds;
- centered point at every height;
- monotonic and continuous sweep;
- mirrored distributions;
- red/blue split;
- luminance and equal-weight gradients;
- trimming;
- RGB thirds;
- moving stripe, runtime vs baked;
- uniform invariance;
- vertical control;
- 7 resolutions and aspect ratios;
- pixel geometries: vertical bar of 18, horizontal bar (mirrored and reversed), angled ±30°, custom;
- Direct vs Virtual;
- directional field widths;
- display rotation and offsets.

Windows tests under Proton were not rerun: the change is portable core and UI code, and the Windows
Clippy build passes.

## Performance

| Measurement | Value |
| --- | --- |
| Sampler, changed frame | 0.0120–0.0121 ms median (unchanged vs parent) |
| Physical bake, 18-point bar | 0.003 ms; directional field 64: 0.009 ms |
| Spatial render / mix (20 devices, Direct) | 0.0071 / 0.0012 ms (`bench-core.txt`) |
| Visualization rebuild | 0.036 ms per point; 0.64 ms for all 18 points (release, headless); 0.56 ms in the app |
| Visualization rebuilds while running | 1 while the engine captured at 30 FPS for more than 10 s; it rebuilds only on selection, room or trim changes |
| Plan invalidations | none from content: an unchanged layout is not republished (engine test), and frame changes do not rebake (`screen_capture_reanalyzes_only_changed_frames`) |
| Process CPU, panel closed / open | 3–4 % / 4 % (30 s windows, release, software-rendered Xvfb; difference within noise) |
| Resident memory, panel closed / open | 129.5 MiB / 129.5 MiB |

## Hardware acceptance

**Status: pending.** Your ScreenGlow instance held the LunaLight when the audit started. It was
not stopped, disconnected or restarted by this work. By the end of the session it was no longer
running, and its log has no exit record. No light was emitted on the real lamp during this work.

Manual sequence, using your normal profile:

1. Open *Settings → Diagnostics → Sampling visualization*. Select the LunaLight, DP‑2 and
   *All points*. Expect u ≈ 0.504 and left/right ≈ 48 % / 52 % while nothing dark is trimmed. The
   *Sampler grid* line shows any trim live.
2. Turn off *Follow the mouse* for the test (Settings → Lighting), so DP‑2 stays the source. Turn
   it back on afterwards.
3. Show each full-screen image on DP‑2 in an image viewer, with no dark window borders. The images
   are synthetic, from `docs/results/sampling-audit/`; or use *Calibrate* with *Send calibration colors to the lights*:
   - red left, blue right: `frame-red-blue.png`. Expect a slightly bluish purple, red share ≈ 0.48;
   - blue left, red right: `frame-blue-red.png`. Expect the mirror, red share ≈ 0.52;
   - RGB thirds: `frame-thirds.png` or *RGB screen sections*. Expect green, with equal small red
     and blue;
   - horizontal grayscale: *Smooth horizontal gradient*. Expect a mid gray, the same with the
     image flipped;
   - moving stripe: *Moving color marker*. Expect it to brighten as the marker passes the center
     third, symmetrically;
   - uniform neutral gray. Expect the same color at every point.
4. Compare the emitted colors in the room preview, light inspector, against the heatmap. Repeat
   step 3 with a dark window covering the left quarter: the *Sampler grid* line reports the trim,
   and the centroid moves right as in the trimming table.

Transmitted RGB values only show what ScreenGlow sends. They are not optical measurements of the
lamp.

## Remaining limitations

- The +0.37 % quantization offset and the dark-border trimming are reference behavior. Two
  possible changes, both needing owner approval and a documented reference correction because they
  change the golden vectors:
  - make the thirds symmetric about the center; with a stride-2 grid starting at 0, the best
    achievable is ±0.5 capture pixel;
  - restrict trimming to symmetric letterbox or pillarbox bars, or to a lower threshold such as
    pure black.
- Negative desktop coordinates were verified by code reading only: the transform offset is a
  region selection. The private Xvfb has a single output at +0+0.
- The visualization shows geometric weights for uniform content. The live per-pixel content
  weight, where brighter and more saturated pixels count more, is described but not drawn.
- On the private Xvfb without a window manager, the window content was drawn at 75 % of the
  window's width; this was not investigated further. Interaction there used scaled coordinates,
  and the heatmap looked moiré-patterned for the same reason.
