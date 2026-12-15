# UI polish and neon canvas — implementation report

Milestone for ScreenGlow v0.2.0. This is a development result for the user's visual acceptance and an independent
functional review. It is not a release and not a visual acceptance.

| | |
| --- | --- |
| Accepted driver architecture | `7fceeab` (unchanged: no file below `crates/screenglow-devices` or `crates/screenglow-platform` differs) |
| Branch before this milestone | `59788a4` |
| Final source revision | `104eb3944c35a12f192e03be4c08ae62622e2444` |
| Development builds and screenshots | `dist/ui-polish-104eb39/` |

No real lamp, no native Windows and no user profile was used. Nothing was pushed or published, and no tag or release
was changed.

## 1. Visual design

The main window is one picture: the room, lit by its own lamps, with the everyday controls drawn into it as light.

- **The room is the light source.** The floor and the walls collect the colors that the lights show right now, with a
  smooth falloff. Lit strips show hot points in a diffuse line, bars a bright core, and the display its left, center and
  right colors. A light that is off or not connected does not shine on the plan and says why.
- **One mood at a time.** Each mode has one neon color around the two existing ScreenGlow accents: Cinema teal, Gaming
  magenta, Music violet, Focus amber, Notifications coral, Ambient blue. Only the active mode shows its color; the
  letters of the others stay unlit gray.
- **Type.** Canvas lettering uses Jost (SIL OFL 1.1, bundled with its license), in spaced capitals for modes and
  controls. The settings window keeps the plain interface font.
- **Movement.** Mode, power and hover states fade in 0.16 to 0.8 s. A light travels around the power symbol, lit
  controls pulse every 5.5 s, and two clouds of light drift in the background. There is no flashing.
- **Technique.** Additive textured triangles in the existing egui/glow renderer, without custom shaders, a new framework
  or a web view.

## 2. Status of the requirements

| ID | Status | Result |
| --- | --- | --- |
| UI-001 | done | **To tray** and its separator are gone. Minimize, close, tray and exit are unchanged and tested. |
| UI-002 | done | The two panel toggles are replaced by one gear. All panel contents are in a native settings window with 13 pages in 3 groups. |
| UI-003 | done | The six modes are luminous letters at the top of the canvas. The active one also has a gliding underline, so it is not marked by color alone. Their values and their right-click reset are unchanged. |
| UI-004 | done | The power symbol is at the left of the room with "LIGHTING ON / OFF". It stands for the engine only; lamp states are shown at the lamps and at the lower left. |
| UI-005 | done | Three independent options, all off by default. See section 4. |
| UI-006 | done | **Follow active window** is on the Capture Source page with pin, unpin and the window list. Value and storage are unchanged. |
| UI-007 | done | −, +, Fit and View are line icons at the lower right, with hover feedback and a lit state while the view differs from the default. |
| UI-008 | done | Decoration runs only while the canvas is visible. See section 6. |

## 3. Where every control went

| Before | Now |
| --- | --- |
| Inspector toggle, panel expander | gear at the upper right |
| Mode buttons, "Reset to defaults" menu | canvas, top; also Settings → Lighting |
| Brightness slider | canvas, below the power symbol; also Settings → Lighting |
| **+ Add** (display, virtual display, light, virtual source) | Settings → Room & Objects; an empty room shows **ADD A LIGHT** on the canvas |
| "Calibrating" and **Finish** | canvas, below the modes |
| Lighting source (Ambilight, Automatic, Game), active source | Settings → Capture Source |
| Follow active window, pin, unpin, window list, captured title | Settings → Capture Source |
| Display choice, Follow the mouse | Settings → Capture Source |
| Round power button | canvas, left |
| Room **Edit** | canvas, bottom: **EDIT** and the name of the selected object; double-click and the object menu as before |
| − / + / Fit / View (Side View, Light Mapping, Screen Field, Influence) | canvas, lower right |
| Incoming spherical field | Settings → Game Integration |
| Status bar: engine | the power symbol |
| Status bar: lights | canvas, lower left: a summary, each light on hover, a click opens Lights & Power |
| Status bar: messages, capture errors | canvas, bottom center |
| Status bar: capture statistics | hover of the light summary; Settings → Diagnostics |
| Side panel **Room**, **Glow Events**, **Calibrate** | Settings pages Room & Objects, Glow Events, Calibration |
| Side panel **Settings** sections | one page each: Lighting, Startup & Behavior, Audio, Game Integration, Lights & Power, Advanced, Software Updates, Storage, Diagnostics |
| "height" below every light | below the selected light; on hover for the others |
| Hint about scrolling and panning | tooltips of the view icons |

The settings window is created on demand, opens centered over the main window and keeps its page and size during the
session. Asking for it again brings it to the front. It disappears with the main window into the tray and returns with
it. It stays usable while the main window is minimized.

## 4. Physical power synchronization

Settings → Lights & Power → Automatic power:

- `Turn on lights when ScreenGlow starts`
- `Turn off lights when ScreenGlow exits`
- `Synchronize light power with the master lighting control`

They send the existing power commands of the engine and the scheduler. The driver contract, ownership, quarantine and
shutdown limits are untouched, and the interface contains no protocol command. They apply to the physical lights placed
in the room, never to emulated, virtual, merely found or unconfirmed imported ones.

**Precedence: the latest request decides, automatic or by hand.**

| Event | Lamps | Remembered "off" |
| --- | --- | --- |
| start option, or synchronization when the lighting starts with the application | all on | cleared |
| lighting started, synchronized | all on | cleared |
| lighting stopped, synchronized | all off | unchanged |
| exit option | all off | unchanged |
| a light switched by hand | as asked | as in v0.1.0 |
| options off | nothing is sent | obeyed as in v0.1.0 |

- An automatic "off" is not remembered for the next start. Otherwise a user of only the exit option would find the
  lights dark after every restart.
- **Late lights.** The scheduler drops a request that could not be started within 8 s. The request made at start is
  therefore renewed until the light was reached: by searching for two minutes while the lighting is stopped, later as
  soon as the light is connected for the lighting. A delivered request is never repeated, whatever its outcome. A later
  request by hand ends the renewal.
- **Order.** "Off" is requested before the lighting ends, so it uses the open connection and is followed by the release.
- **Exit.** "Off" is requested before the engine releases the lamps. ScreenGlow then waits until every light has an
  outcome, at most 8 s, and calls `Scheduler::close` with its accepted limits (30 s + 2 × 5 s). Only a state reported by
  the light counts as done; everything else is logged as not confirmed.
- **Failures.** If an automatic request is not confirmed by every light, the canvas says how many confirmed. Lights
  without power control, lost answers and unreachable lights count as not confirmed.
- **Not an exit:** hiding in the tray, minimizing, and "Update & Restart", which neither switches off nor, in the new
  process, on. `--headless` ignores the options like the other startup preferences.

## 5. Profiles

- The format version stays 4. `power` is stored only after the user turned an option on; profiles that do not use it are
  written exactly as before. Existing profiles load with all three options off.
- The released v0.1.0 program opens a profile with `power`, ignores it and drops it when it saves: going back to v0.1.0
  turns the options off.
- `controls_expanded` and `inspector_visible` are no longer used but still preserved for v0.1.0.
- `tools/check-v0.1.0-compatibility.sh` with the released program passes.

## 6. Resource usage

Measured on the development machine (GeForce RTX 3070 Ti), release builds, window 1320 × 820, four emulated lights with 18
points, a moving test image as source (so that colors change continuously), 16 s per state, two rounds. CPU is percent
of one core. The window ran on an invisible X server with the NVIDIA driver. The new build was `28a7656`; the two later
commits changed one text and the colors of dark points.

| State | CPU `7fceeab` | CPU new | Interface frames/s, old → new | Memory, old → new |
| --- | --- | --- | --- | --- |
| visible, lighting on | 2.7 – 2.9 % | 6.6 – 6.8 % | 22 → 35 | 85 → 87 MiB |
| visible, lighting off | 0.1 % | 3.2 % | 0.5 → 25 | 83 → 86 MiB |
| minimized, lighting on | 0.6 % | 0.6 % | – | 85 → 87 MiB |
| hidden in the tray, lighting on | 1.1 – 1.2 % | 1.0 – 1.1 % | 7 → 7, empty | 85 → 87 MiB |
| hidden in the tray, lighting off | 0.0 % | 0.0 % | – | 85 → 87 MiB |

- **GPU:** NVML reports 0 – 4 % for the old and 0 – 8 % for the new visible window, with the GPU at its idle clock of
  about 310 MHz. Single readings jump by several percent, so this shows only the order of magnitude. Minimized windows
  read 0 %; hidden ones 0 and 2 %, which is within that noise.
- **Hidden in the tray** egui still runs short passes for the tray and the engine, as before; they contain no shapes.
- Frames rise above the 22 of the old window because decoration is drawn between color changes.
- **Without a graphics driver** (software OpenGL, one round of 10 s per state) the same scene costs, old → new: visible
  with lighting 63 → 206 %, visible without lighting 1 → 111 %, hidden with lighting 19 → 2 %, hidden without 0 → 0 %
  of one core. The canvas needs a working graphics driver to be cheap.

## 7. Screenshots

All are of the running Rust application with an isolated profile and emulated lights, in
`dist/ui-polish-104eb39/screenshots/`:

| File | Shows |
| --- | --- |
| `01-lighting-on-cinema.png`, `01-lighting-on-test-colors.png` | lighting on, from a desktop picture and from a calibration image |
| `02-lighting-off.png` | lighting off |
| `03-mode-*.png` | the other five modes |
| `04-settings-*.png` | six pages of the settings window |
| `05-size-1000x640.png`, `05-size-760x520-minimum.png` | smaller windows, the second at the minimum size |
| `06-selected-light.png`, `07-object-menu.png`, `08-view-options.png` | editing and view options |
| `09-high-dpi-200-percent.png` | 200 % scaling |
| `10-windows-build-under-proton.png` | the Windows build under Proton |

## 8. Verification

| Check | Result |
| --- | --- |
| `cargo fmt --check`, Clippy with `-D warnings`, Linux and Windows targets | clean |
| Workspace tests on Linux | 473 passed, 0 failed, 4 ignored (need hardware or a system service, as before) |
| 53 reference vectors, parity suites | pass |
| v0.1.0 compatibility, including the released program | pass |
| Windows build under Proton 11: application and core unit tests | 167 passed, 0 failed, 1 ignored |
| Windows build under Proton 11: window | the final build starts, draws and ends (`10-windows-build-under-proton.png`); opening and closing the settings and minimizing were checked on an earlier build of this milestone |
| Deliberate defects in the new logic (15) | 13 detected at once. One hit a redundant check, which was removed. One survived and led to an additional test, which detects it. |

New tests drive the complete application without a window: mode switching and preserved values, all controls at the
minimum size, the settings window's life, the moved capture option, minimize and tray, suspended and resumed decoration,
and automatic power from the settings through the engine and the scheduler to a fake lamp (start, late light, exit,
master control, remembered "off", lost answers, missing power control, unreachable light, update restart).

The accepted driver test campaign, hardware tests and SGLP credential tests under Proton were not repeated.

## 9. Builds

Unsigned development builds. SHA-256, also in `SHA256SUMS`:

| File | SHA-256 |
| --- | --- |
| `linux-x86_64/screenglow` | `376072b6af9440448e1c2df8c2340a86a85386db4b0b405c29aaae1705fcc834` |
| `linux-x86_64/screenglow-cli` | `d6190be868c6e14cc785f552f6be92caf110b4c00f4e5f43aec143210700aa79` |
| `windows-x86_64/screenglow.exe` | `9855c45811211c1da3a2f39b96887e8030016814e1cbedad397e93728f204687` |
| `windows-x86_64/screenglow-cli.exe` | `de3bfeec1b911151f5b35484c88f70853bc2a99c039b6b3736ed4e5296e20fde` |

The Windows files are also in `~/common/ScreenGlow-ui-polish-104eb39/`. `ScreenGlow-acceptance-7fceeab/` and
`dist/driver-ownership-7fceeab/` were not changed.

## 10. Limitations

- The appearance on native Windows, automatic power with a real lamp and exit timing with a real lamp are not tested.
- A window that is merely covered by others keeps drawing at 25 frames per second: X11 desktops do not report this.
- The settings window is drawn together with the canvas. While both are visible, both are painted.
- If the system ends ScreenGlow at once, for example when Windows shuts down, the exit option cannot switch lights off.
- An unreachable light delays the end of the process by up to 8 s more than before. Starting ScreenGlow again during
  that time reports that it is still running.
- If synchronization is turned off while the lighting is stopped, lights it switched off stay off in this session until
  they are switched on by hand.
- A light that was unreachable when the master control started the lighting gets no second power command. Frames wake
  SurpLife lamps anyway.
- Stopping the synchronized lighting and quitting within a fraction of a second can interrupt the "off" command, like any
  other power command before.

## 11. Signed commits

- `aac2385` Bundle the Jost typeface for the canvas lettering with its license
- `96876d2` Turn the main window into a neon lighting canvas and move the technical options to a settings window
- `8ae7854` Add optional automatic power of the lights at start, at exit and with the master lighting control
- `6e0d424` Refine how lights, the display and slow decoration are drawn on the canvas
- `d532217` Draw lit lamps with a hot core and even light around them
- `4a49e96` Open the settings window in the middle of the main window
- `94b385f` Test that a minimized canvas rests while it hosts the settings window
- `28a7656` Show on the plan only lights that can show the lighting and keep the engine state apart from a calibration
- `3e52dd3` Mention automatic power next to the startup options
- `104eb39` Keep points without light dark on the canvas
- the commit that adds this report
