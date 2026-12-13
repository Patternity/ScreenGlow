# Source switching and desktop acceptance

## Failure reproduced

The running demonstration receiver showed the reported failure after the sender stopped. Its isolated configuration selected Automatic, defined Screen as the base source and bound both the capture selection and the room display to `SG-Lab` (labelled Game display). The desktop exposed `DP-2` and `HDMI-0`, with no X11 output named `SG-Lab`.

The absence of a game session selected the screen fallback. Capture then failed before acquiring a frame. `Engine::render_lighting` had no palette and called `release_frames`. The output scheduler removed its targets, accounting for both the physical and simulated Disconnected statuses. The engine's running flag remained true. This failure occurs before BLE frame encoding or transport.

## Changes

- The main toolbar shows Ambilight, Automatic and Game, alongside the current output/game, waiting state, capture errors and connected-light availability. Selecting Ambilight or Automatic selects Screen as the base. Selecting Game uses the waiting-dark policy. Existing configurations with explicitly saved Static or Events base sources are preserved until the user selects one of the new controls.
- `Engine::capture_lighting` considers only outputs that are both live and placed in the room. When the current target cannot be used, it prefers the configured live room display or the sole eligible display. An ambiguous or empty room shows a selection error. The runtime fallback does not overwrite the saved display bindings. Native source selection continues to use the room Listener Anchor.
- Native preview uses the spherical field and room anchor. The screen field, screen mapping and Side View are gated during native lighting. Their preferences are retained for Ambilight.
- The interactive demonstration was copied into a separate profile. The same room/display geometry and physical device were preserved, while the copied display and its anchor were bound to DP-2. The original demonstration and user configuration were preserved.

## Verification

- `automatic_recovers_live_capture_without_releasing_receivers` drives the engine through three source handovers and verifies recovery from a phantom selection when a single live placed output exists. It checks the receiver frame set across transitions and verifies forced Ambilight with a game present. The existing capture-error case still verifies release when capture genuinely cannot resume.
- [Desktop metrics](docs/results/source-switching/desktop.log) record the actual GNOME/X11 receiver, DP-2, and one connected LunaLight. The process first started without a sender. It completed three visible Automatic round-trips, with two graceful SIGINT stops and one abrupt SIGKILL. A separate visible cycle selected Ambilight with the sender connected and then selected Automatic again using the real toolbar. A tray cycle verified the withdrawn window, native replacement, and Ambilight recovery before restoring it.
- Screen capture reached roughly 27–31 FPS in the sampled Ambilight intervals. Incoming game fields reached roughly 60 Hz. The recorded handover windows reported LunaLight connected and host write activity. These are host observations. Perceived color and optical response require visual confirmation.
- [Linux verification](docs/results/source-switching/linux.log) and [release build](docs/results/source-switching/release.log) contain the automated run. The same newly built executable was launched for the desktop test. The demo remains in Automatic on DP-2 with the test sender stopped.
