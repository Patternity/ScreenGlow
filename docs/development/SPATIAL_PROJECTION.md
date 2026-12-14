# Spatial projection

See the [independent spatial and performance audit](PERFORMANCE_REGRESSION_AUDIT.md) for measured repaint costs, plan reuse and release verification.

This document describes how ScreenGlow maps a display's picture onto lights in the room:
why lights appeared to pick different horizontal bands when they moved across the plan,
the Physical Display projection that fixes it, and how it relates to the older models.

## Coordinate conventions

| Axis | Meaning | Edited by |
| --- | --- | --- |
| X | Horizontal position across the room plan (meters, right is +X) | Dragging on the plan, inspector |
| Y | Horizontal depth of the room plan (meters, down the plan is +Y) | Dragging on the plan, inspector |
| Z | Height above the floor (meters, up is +Z) | **Only** the "Height above floor" control |

The room editor is a top view. Dragging an object changes X and Y only; the regression test
`room::tests::dragging_changes_plan_position_but_never_height` pins this. A display has a
center (X, Y, Z), a width, an aspect ratio and a facing angle: `right = (cos a, sin a)`,
`forward = (−sin a, cos a)`, clockwise positive. Portrait or landscape is the image aspect;
a display is always a vertical plane. Fixture points come from the universal pixel layouts
(single point, vertical/horizontal/angled light bar, LED strip, screen perimeter, matrix,
custom XYZ): each point has its own XYZ, and its index is its hardware index. Reverse Pixel
Order renumbers points; it never moves them.

## What caused the reported behavior

The investigation reproduced the effect with synthetic band images (test
`reference_models_shift_rows_with_depth` in `crates/screenglow-core/tests/physical_projection.rs`)
and established:

- **Not the coordinate transform or the UI.** Plan dragging already changed only X and Y,
  and the plan-to-room transform was correct.
- **The projection semantics.** The live configuration used the Virtual lighting mode. In
  that mode physical points read the **directional field**: the engine takes the direction
  from the display center to each point, `elevation = asin(dz / r)` with
  `r = |(lateral, depth, dz)|`, and reads the image row `0.5 − elevation / π` (each sphere
  cell is the reference cone lookup of a virtual point at 1.5 display widths with that
  explicit row). The row therefore depends on `r`, which grows with the plan distance. Moving
  a light toward the display drives every elevation toward ±90° and spreads its points over
  the top and bottom rows (collapsing at the poles); moving it away squeezes every point into
  the middle row. On a plan with the display on the top wall this is "moving the light up and
  down picks different horizontal bands".
- **The Direct (cone) formula had the same kind of dependence** for modern layouts:
  `row = 0.5 − dz / (H · spread · (1 + 0.22·|depth|))`. Distance compressed the vertical
  mapping, the horizontal *spread* setting also compressed it (with the default 1.5 an
  aligned, display-high bar read only the middle two thirds of the picture), and a point at
  exactly the display's center height read the whole-frame average instead of the middle
  band. Legacy vertical fixtures used explicit image rows in Direct mode, so they ignored
  height entirely.
- **Defaults contributed confusion, not the effect.** Displays and lights were created at
  Z = 0 (the floor), so heights carried no meaning in new rooms.

The reference models are kept exactly (the 53 golden vectors still pass, now with the
projection pinned to the model each vector was generated with).

## The Physical Display projection (new default)

`projection::bake_physical` treats the display as a vertical plane whose image rows spread
horizontally at their physical height. For a point P and display S, with half-width
`w = width / 2` and image height `H = width / aspect`:

```text
lateral = right · (P − S) / w          (−1 … 1 across the display)
depth   = forward · (P − S) / w        (signed; behind the display is negative)
row     = clamp(0.5 − (z − S.z) / H, 0, 1)    z = the point's (fitted) height
beyond  = |row_unclamped − row| · H / w      (height above/below the picture)
distance = |(lateral, depth, beyond)|
widening = 1 + 0.22 · |depth|
position = lateral / (spread · widening)  → left / center / right blend
blur     = 0.45 · distance / (distance + 4) → ambient share
gain     = 1 / (1 + attenuation · distance / 4)
```

The two nearest band rows are interpolated as in the cone model; horizontal blending, the
ambient share, the distance attenuation and the L/C/R sections are unchanged. What changed:

1. **The image row depends only on height.** Moving a light across the plan (any X/Y,
   in front of or behind the display) never shifts which rows its points read. Height and
   tilt do, point by point.
2. **Distance only blurs, widens and dims.** It mixes in more of the ambient color, widens the
   horizontal blend and applies the attenuation setting.
3. **Points above or below the picture read its top or bottom row**, with the extra height
   counted as distance (more ambient). A bar on top of a monitor reads the top band; one under
   it the bottom band.
4. **Behind the display works like in front of it** (classic Ambilight on the wall): nothing
   is culled because it sits behind the source plane.
5. **The spread setting is horizontal only** ("Horizontal spread" in Advanced).
6. Rotated displays, any aspect ratio and multiple displays use their own geometry; the plan
   for the active display is baked with that display.

The sampler is unchanged: a 128×72 reduced frame is analyzed into up to nine horizontal
bands, each split into left/center/right thirds plus an ambient mean. Vertical resolution is
therefore up to nine rows, horizontal resolution three sections; a six-stripe vertical test
image reads as three blended thirds. This is the reference sampler and was kept.

### Vertical fit: physical size versus light mapping

Real fixture sizes are often unknown. Each light has a `vertical_fit`:

- **Physical** (default for existing lights): every point reads the row at its real height.
- **Display** ("Match display vertical span"): the light keeps its real size and center
  height, but its distinct height levels are spread over the display height as if they were
  centers of equal segments. The top point reads the top of the picture and the bottom point
  the bottom, whatever the bar's real length. Moving the light up or down still shifts the
  mapping by the same amount; tilt still uses per-point heights.

Legacy vertical fixtures (the classic shape with explicit image rows) behave like a
Display-fitted bar in the Physical model. For a legacy fixture whose center height equals
the display center (true for the existing configuration, both at Z = 0) the rows are exactly
the ones the legacy Direct mode used.

## Other models (Advanced → Projection model)

| Model | Stored as | Rows depend on | Use |
| --- | --- | --- | --- |
| Physical display | `"Physical"` | point height (and fit) only | Default for every configuration |
| Reference cone (v1 Direct) | `"Cone"` | height, depth and spread | Compatibility with the previous Direct mode |
| Directional field (sphere) | `"Directional"` | elevation angle from the display center | The previous Virtual-mode field: an angular, artistic field around the display |

The projection model is independent of the lighting mode. "Virtual sources" (stored as the
Virtual lighting mode) adds local virtual emitters and the Spatial Audio Field; it no longer
changes what the room coordinates mean. A screen-colored virtual emitter takes its own
colors through the selected projection at its own XYZ.

Configuration format 2 adds `projection` (settings), `vertical_fit` (lights), `name`
(displays, omitted when empty) and `blend` (event rules, omitted when absent). Format 1 files
are migrated explicitly (`config::migrate`): the projection becomes Physical and nothing else
changes; the original file is kept as `config.v1.json` before the first save. Geometry,
device identities, pixel order, display bindings, emitters, audio routes, scenarios and event
rules are untouched.

## Starting geometry and alignment actions

New objects only (existing geometry is never changed automatically):

- A new display stands on a desk: bottom edge at 0.75 m, so `Z = 0.75 + H/2`.
- A new multi-point light becomes a vertical light bar beside the active display, at the
  display's center height, with layout height = display height and **Match display vertical
  span** on (its real size is unknown). A single-color device becomes a single point.
- A new virtual source sits in front of the display at its center height.

Explicit actions in the light inspector:

| Action | Effect |
| --- | --- |
| Align with display height | Moves Z so the light's vertical center equals the display center (size unchanged) |
| Center on display | Moves the light sideways onto the display's center line, keeping depth and height |
| Match display vertical span | Toggles `vertical_fit` between Display and Physical (size unchanged) |
| Reset alignment | Tilt 0, aligned height, span matched |

The light can always be given any height, size, tilt and position afterwards.

## Light Mapping and the side view

`spatial::light_mapping` returns, for one light, the exact baked lookups the engine renders
with: per point, the palette taps (band row × section) and the distance gain. It runs the
same `bake_device` code as `SpatialPlan::new` (directional lookups are expanded through their
grid cells); the test `light_mapping_preview_equals_the_baked_lookups` compares it with the
plan for all three models. The UI recomputes it only when the geometry, the selection or the
palette band count changes.

- **Plan overlay (exact):** lines from each point of the selected light to the left, center
  and right thirds of the display, with opacity equal to the baked weight.
- **Display map (exact):** the live palette as bands × thirds; each point sits at its
  weighted image position; hovering a point outlines the cells it reads with their weights.
- **Side view (exact):** the display's rows at their physical heights and each point at its
  height and distance, joined to the image height it reads. With the Physical model the lines
  stay level when the light moves closer or farther.
- **Screen field (approximate, labelled as such):** a soft illustration of the whole-frame
  left/center/right colors in front of the active display and its ambient color on the wall
  behind it. It is drawn from the palette only and is not used for any light.

## Calibration Mode

`calibration::Pattern` renders deterministic test images into the same 128×72 RGB frame a
capture backend produces: horizontal bands (red, yellow, green, cyan, blue, magenta from the
top), vertical bands, RGB thirds, four quadrants, horizontal and vertical hue gradients, a
moving white marker and uniform primaries (2 s each). While calibration runs, the engine
samples the pattern instead of capturing the display and renders it through the normal
plan, compositor, events and preview, for the active display (or the first placed display).
Without "Send calibration colors to the lights", devices keep their last frame and only the
editor shows the expected colors; with it (while lighting runs) devices receive the
calibration frames. Calibration is engine state only: it is never saved, and finishing it
returns to the configured source with its live colors. It works with emulated lights.

## Tests

`crates/screenglow-core/tests/physical_projection.rs` (16 tests) drives the real sampler,
bake and render with synthetic images: band order on an aligned bar; depth and horizontal
moves keep the row mapping identical; height changes shift it; horizontal moves change the
left/right mapping; uniform images; tilt uses per-point heights; reversed hardware order;
fixtures behind the display and a perimeter strip; rotated, portrait and ultrawide displays;
multiple displays; horizontal, single-point and custom layouts; display fit versus physical
size and legacy fixtures; local virtual emitters; Light Mapping equals the baked lookups for
every model; and the reference models' depth dependence. New behavior is pinned by these
semantic tests rather than by regenerating the reference vectors, which still pass unchanged.
