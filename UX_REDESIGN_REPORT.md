# UX redesign report

Stage date: 2026-12-12. Scope: room editor, light mapping, calibration, Glow Events editor,
system clipboard, Windows GUI/CLI lifecycle, friendly names and overflow, overall layout.
The engine, Spatial Baking, latest-state delivery, scheduler and platform adapters were
kept; see [SPATIAL_PROJECTION.md](SPATIAL_PROJECTION.md) for the projection fix.

## Layout and progressive disclosure

The room plan is the main workspace. Everything a typical user needs is visible at once;
everything else is one click away.

| Area | Contents |
| --- | --- |
| Toolbar | Start/Stop, the six scenarios (Cinema, Gaming, Music, Focus, Notifications, Ambient), brightness in %, **+ Add** (display, light, virtual source), and a calibration banner with Finish while calibrating |
| Plan | Top view with grid and 1 m scale, zoom (wheel, +/−, Fit, double-click empty space), pan (drag empty space, right or middle drag), overlays (Light mapping, Screen field, Influence, Side view; gathered in a View menu in narrow windows) |
| Side view | Under the plan for the selected physical light: display rows and light points by height |
| Side panel | **Room** (overview or the selected object's properties), **Glow Events**, **Calibrate**, **Settings** |
| Status bar | Lighting on/off, active display (friendly name), per-light connection chips; the engine status line only while running |

Settings keeps the everyday lighting options open (source, display, follow mouse, virtual
sources, saturation, smoothing, gentle effect) and collapses Audio, Lights and Bluetooth,
Advanced (projection model, horizontal spread, attenuation, rates, directional field, live
preview, manual override) and Diagnostics (capture/composition FPS and timings, bake time,
CPU, memory, palette bands, per-link Hz/write/wait/replaced/pending, configuration and log
paths with Copy buttons). Hardware indices, system identifiers, raw masks and transport
details appear only in Advanced sections.

Visual direction: dark interface (forced, see Windows below), teal and magenta accents, a
custom HSV picker, swatches, segmented choices, translucent label backdrops on the plan.
Glyphs missing from the bundled fonts were replaced by text or drawn indicators.

## Room editor

- **Displays** are drawn as physical objects: a dark body, a bright front face, a facing
  arrow and the friendly name behind. The inspector edits name, width, aspect (presets or
  exact, or the display's own), center height with edge heights, facing (±90°, turn around,
  "Stand on a desk"), "Light from this display", removal, and Advanced details (system
  identifier with Copy, desktop position, binding to another connected display).
- **Lights** are drawn from their real geometry at the native point count with live colors:
  a vertical stack becomes a capsule ordered by height, other layouts show every point. Each
  label shows the height. Virtual sources are dashed discs with their reach.
- **Selection and dragging:** clicking selects; dragging moves X/Y only; a rotation handle
  turns the selected display (facing) or light (layout axis) in 5° steps (1° with Shift).
- **Light inspector:** name; live color strip (highest point first); placement with an
  explicit **Height above floor** (± 5 cm buttons); layout (friendly names), length/height,
  rotation (±15°), tilt; **Alignment with the display** (Align with display height, Center on
  display, Reset alignment, Match display vertical span, with the light's and the display's
  height ranges); **Light mapping** (display map); power on/off; Advanced (reverse pixel
  order, layout points, classic orientation, group, tags, update cap, device identifier with
  Copy, native points and link figures, "Convert to a vertical light bar").
- **Virtual source inspector:** color from display or fixed (picker), strength %, reach,
  falloff, height; a prompt to turn virtual sources on when they are off.

## Light mapping, side view and calibration

Described in [SPATIAL_PROJECTION.md](SPATIAL_PROJECTION.md#light-mapping-and-the-side-view).
The exact views use the engine's baked weights (`spatial::light_mapping`); the screen field
is labelled as an approximate illustration. Calibration offers eight patterns as cached
previews, Start/Finish, "Send calibration colors to the lights" (effective while lighting
runs) and the expected colors of the selected light.

## Glow Events editor

The old six text fields were replaced:

| Field | Control | Notes |
| --- | --- | --- |
| Color | HSV picker (saturation/brightness square and hue strip), eight swatches, HEX field with Copy | HEX accepts pasted text |
| Duration | Slider 0.1–5 s with exact value entry | |
| Intensity | Slider 0–100 % | Stored as 0–1 as before |
| Style | Highlight (Replace) or Soft pulse | See below |
| Priority | Low (0), Normal (1), High (2), Critical (3); other stored values show as "Custom (n)"; exact value in Advanced | Semantics unchanged |
| Target | All lights, Physical only, One light, Group, Tag (only the choices that exist); custom expressions shown as such; raw expression in Advanced | One light is stored as `device:<id>` |
| Points | Presets (Top 2, Bottom 2, Middle, Whole light, Pick points) and the Range Slider on a picture of the light | Raw mask in Advanced |

**Range Slider.** The selected light is drawn as a column of its points in physical order
(highest at the top, from the real geometry, so reversed wiring is handled). Beside it a
track has two independent handles (Start and End); dragging between them moves the range;
clicking the track moves the nearer handle; clicking a point selects that single point, or
toggles it in "Pick points" mode. The selection is drawn on the light in the event color,
with the start, end, count and place ("Points 11–18 of 18 · top of the light · 8 selected").
The light shown is the first physical light the target selects.

**Masks.** Ranges are stored as normalized physical spans, `span:LOW,HIGH` (0 = bottom or
start, 1 = top or end, inclusive, padded half a point so boundaries fall between points), so
the same zone fits lights with other point counts. The top or bottom two points are stored as
the existing `Top`/`Bottom` masks, the whole light as `All`, single points picked one by one
as `pixels:` lists. Existing masks are unchanged: `pixels:16,17` loads, is shown on the
slider at its physical position and is saved back verbatim unless the user edits the points.
For flat fixtures the span runs along the widest horizontal axis (as Top/Bottom always did);
matrices and custom layouts are ordered by height, with Pick points for exact choices.

**Test Event.** The button sends the unsaved draft (`Command::TestEvent`) through the
normal event path: targets, masks, priority, coalescing, cooldown, the compositor and the
device scheduler; there is no separate BLE path. It bypasses only the Lamp Confirmations
switch, because the user asked for this event. The report line shows Event active (with the
number of lights and points), Event completed, Device disconnected during the event,
Lighting is stopped (with a Start button), No matching targets, Device disconnected, The
selected range has no points, Event suppressed (equal priority active), Cooldown active,
Higher-priority event active, or Invalid event color. When the event ends, the lights show
the newest base frame (the compositor keeps the unmodulated smoothed base).

**Save, Revert, Recommended.** Saving stores every field. An event without a saved rule
opens with the recommended settings and says so: until it is saved it keeps its original
soft pulse in normal operation.

### Visibility of events

Checked in the compositor: the final color of a selected point is
`mix(base, event color × brightness, intensity × envelope)`. The event layer comes after
smoothing, audio modulation and the decorative tint, and before the manual override (which
still wins, as before). There is no per-device brightness limit in the model; the global
brightness scales the event color, so events never exceed the user's brightness.

The original **Soft** envelope rises over 24 % and falls over 76 % of the pulse, so it only
peaks for an instant; with the built-in defaults (0.62 s, 38 %) a point reaches at most 38 %
of the event color, which explains the early "too subtle" impression. The new **Replace**
("Highlight") envelope fades in over at most 0.25 s, holds, and fades out over at most 0.5 s;
at 100 % it replaces the base color of the selected points for most of the duration, with no
strobe. New rules default to 2 s, 100 %, Highlight, Top (the two physically highest points).
Rules saved before keep `blend` unset and render with the soft envelope exactly as before;
built-in events without a rule keep their defaults.

## System clipboard

**Cause.** `eframe` was built with `default-features = false` and only `glow`, `x11` and
`default_fonts`. eframe 0.38's `clipboard` feature (which enables `egui-winit/clipboard`,
i.e. `arboard` and `smithay-clipboard`) was therefore off, so egui fell back to its
in-process clipboard: Ctrl+C/Ctrl+V worked only inside ScreenGlow, never with other
applications, on Windows and Linux alike.

**Fix.** The workspace enables the real `clipboard` feature (no custom clipboard). On Linux
`arboard` talks X11 through `x11rb` and Wayland support is loaded at run time; no system
libraries or headers were added (the binary still links only libc, libm and libgcc_s). On
Windows it uses the native clipboard API. "Copy" buttons were added for HEX colors, system
identifiers, device addresses and file paths.

**Verification (Linux, private Xvfb).** An X11 helper (`clipboard_probe` example) played the
external application: copying the HEX color in ScreenGlow and reading it externally returned
`#39DA70`; an external `#FF00AA` pasted with Ctrl+A, Ctrl+V into the HEX field changed the
event color; a Unicode display name was copied out with Ctrl+C, an external
`Телевизор 📺 «Гостиная»` was pasted in and saved verbatim, Ctrl+X cut it to the external
reader and an empty name, and Ctrl+V restored it. The bundled egui fonts cannot draw some
emoji (📺 shows as a box); the text itself is stored and copied intact. Native Windows
clipboard behavior must be confirmed by the user.

## Windows GUI and CLI lifecycle

**Problem.** The single executable used the console subsystem, so starting the GUI opened a
console window.

**Architecture.** The application is now a library with two thin executables built from the
same code and accepting the same options:

| Executable | Subsystem | Use |
| --- | --- | --- |
| `screenglow.exe` | Windows GUI (`windows_subsystem = "windows"`, PE subsystem 2) | Normal desktop start: no console window. When started from a terminal with options it attaches to the parent console so `--help` and errors are visible (shells do not wait for GUI-subsystem programs). |
| `screenglow-cli.exe` | Console (PE subsystem 3) | PowerShell/cmd: shells wait for it, output goes to the console, exit codes are returned (0 success, 1 failure, 2 invalid options), Ctrl+C/Ctrl+Break stop it cleanly; `--headless` runs without a window, without it the same window opens. |

On Linux both binaries exist and behave identically (`screenglow` remains the main one).

**Logs.** Both write to stderr and to a rotating file: `%LOCALAPPDATA%\screenglow-rs\logs\screenglow.log`
on Windows, `$XDG_STATE_HOME/screenglow-rs/logs/screenglow.log` (or `~/.local/state/…`) on
Linux, or `<config root>/screenglow-rs/logs/` with `--config-root`. The file rotates at
2 MiB and keeps two old files (`.1`, `.2`), so it never exceeds about 6 MiB. Only engine and
device diagnostics are logged: never screen pixels, audio samples or clipboard contents. The
Diagnostics section shows the log path.

**Theme.** On Windows egui followed the light system theme, which left our dark palette
unused (caught in the Proton smoke run). The theme is now forced to dark for both egui
theme slots.

## Friendly names and overflow

Displays are shown by the user's name, else the monitor name the platform reports (the part
before the GDI device name; `Generic PnP Monitor` is ignored), else `Display N`, with
resolution and refresh as a subtitle. Windows interface paths (`\\?\DISPLAY#…#{…}`), GDI
names and long hex strings are recognized as identifiers and never used as titles; they
remain the configuration key (`output`) and are visible under Advanced details. Lights use
their name or their kind. Text that can grow (toolbar banner, status bar, inspector titles,
lists, combo boxes, the plan) is truncated with an ellipsis and shows the full text on hover;
the status bar's light chips scroll horizontally; the plan's labels are shortened to 22
characters. The UI was exercised with an 87-character Cyrillic/emoji display name and long
light names, at 1600×1000 and at the minimum 760×520 window (the plan overlays collapse into
a View menu and the side panel is limited to half the window).

## Automated UI checks (private Xvfb, emulated lights)

All checks ran on a private Xvfb display with an isolated configuration root and
`--no-bluetooth`; the user's configuration was never touched.

| Check | Result |
| --- | --- |
| Startup with a format 1 configuration | Migrated; `config.v1.json` kept; saved as format 2 on first change |
| Room rendering, displays, lights, virtual source, long Unicode names | Rendered; names truncated with tooltips |
| Selecting and dragging a light | X 4.25 → 4.96, Y 0.85 → 2.01, **Z unchanged 1.25** (read back from the saved file) |
| Height control | +5 cm: Z 1.25 → 1.30, X/Y unchanged |
| Light mapping, display map, side view | Drawn from baked weights; side-view lines level |
| Calibration (horizontal bands) | Emulated LunaLight shows red → magenta top to bottom; a bar above the display reads the top band |
| Calibration (vertical bands, sent to lights) | Right light reads the right third; strip behind the display shows left → right colors; devices receive frames |
| Glow Events editor, HSV picker, presets | Working |
| Range Slider | Dragging Start from point 17 to 11: "Points 11–18 of 18 · top of the light · 8 selected" |
| Test Event (unsaved) | "Event active · 2 lights · 16 points"; selected points lit, others unchanged; returns to the base |
| Clipboard copy/paste/cut with an external X11 client | All passed (details above) |
| Scenario switching | Gaming → capture 60, composition 60, smoothing 0.08, audio on (back to Cinema stopped the audio monitor) |
| Settings, Advanced, Diagnostics | Working |
| Window resize to 760×520 | Layout adapts |
| Restart persistence | Names, positions, scenario and rules restored |
| Shutdown | SIGTERM and `--seconds` exit 0; headless CLI exit 0; invalid option exit 2 |
| Minimizing | Not exercisable on Xvfb without a window manager; the engine's hidden-window behavior is covered by the existing engine test `stopped_hidden_engine_blocks_and_hidden_preview_is_skipped` |

These are automated smoke checks with screenshots; they are not a usability evaluation by a
person.

## Screenshots

`docs/screenshots/` (real application on Xvfb, software rendering):

| File | Shows |
| --- | --- |
| `01-room-editor-selected-fixture.png` | Main window, selected light, inspector, light mapping, side view |
| `02-light-mapping-calibration.png` | Horizontal-band calibration with mapping, side view and display map |
| `03-calibration-vertical-bands.png` | Calibration panel, vertical bands sent to the lights, approximate screen field |
| `04-glow-event-editor.png` | Event editor: HSV picker, timing, priority, target, points |
| `05-glow-event-range-slider-test.png` | Range Slider with points 11–18 selected and an active Test Event |
| `06-advanced-settings.png` | Settings with Advanced and Diagnostics open |
| `07-display-long-unicode-name.png` | Display inspector with an 87-character Unicode name |
| `08-small-window.png` | Minimum window size |
| `09-windows-build-under-proton.png` | The Windows executable under Proton 11 on Xvfb (not native Windows) |

## Performance of the interface

Measured on Xvfb with Mesa software rendering (llvmpipe), process CPU in % of one core over
10 s, 1320×820 window, two emulated lights; the captured screen contains the ScreenGlow
window itself. GPU-accelerated desktops spend far less on drawing; compare these numbers
only with each other.

| State | CPU | RSS |
| --- | ---: | ---: |
| Stopped, window visible | 2.6 % | 119 MiB |
| Running, preview visible, nothing selected | 3.3 % | 120 MiB |
| Running, light selected, light mapping + side view on | 5.5 % | 122 MiB |
| Running, light selected, mapping and side view off | 3.4 % | 123 MiB |
| Running, live preview off | 3.0 % | 120 MiB |
| Calibration, static pattern | 3.0 % | 124 MiB |
| Calibration, animated moving marker | 88.7 % | 124 MiB |
| Headless engine, no window (`screenglow-cli --headless`, capture 30 Hz) | 0.5 % | 6–7 MiB |

The animated calibration pattern redraws the window at the engine's preview cadence
(15 Hz) plus link-status updates and egui's own animation frames (about 31 frames/s
measured); with software rendering that costs most of a core. It was first measured at
144 % with per-frame drawing of all pattern previews; previews are now cached textures and
only the running animated pattern refreshes, at most at 10 Hz. Static patterns and normal
operation stay at 3–5 %. The engine is unaffected by UI speed: it runs on its own thread,
publishes the latest view and never waits for the window.

## Remaining limitations

- Native Windows clipboard, console attachment, GUI-subsystem launch behavior, DXGI capture,
  WASAPI audio and WinRT Bluetooth have not been run on real Windows in this stage.
- Physical lamp behavior of the new projection, the Range Slider zones and Test Event on the
  real LunaLight was not visually confirmed (the user was asleep; no light effects were run).
- Some emoji are drawn as boxes by egui's bundled fonts; loading system fonts would require
  fontconfig development files that are not installed.
- Minimizing could not be automated without a window manager on Xvfb.
- The sampler's horizontal resolution is three sections (reference design).
