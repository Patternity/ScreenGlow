# Compact inspector verification

The desktop now opens in compact mode for configurations without an inspector preference. The toolbar pane button saves the preference without sending an engine settings update. The Room, Glow Events, Calibrate and Settings tabs retain their in-session state while hidden. The room viewport uses the available space and keeps the selected item, relative zoom and room-space camera center.

The plan View menu toggles Side View, Light Mapping, Screen Field and Influence separately. There is one Side View renderer on the plan. Inspector-only previews are drawn only when their panel is open. Explicitly enabled plan overlays remain available with the inspector closed.

- [GUI interaction](gui-interaction.log) ran on an isolated X server against the release executable and a disposable copy of the scene. The script verified clicks, resizing, scroll zoom, closed-panel fixture/display/anchor drags, open-panel fixture drag and visibility after a process restart. Drags preserved properties other than the tested coordinates.
- [Linux verification](linux.log) covers formatting, strict Clippy, workspace tests and all 53 reference vectors.
- The [release build](release.log) was launched separately on the real GNOME desktop for visual review. The live profile remained in Automatic on DP-2 and retained the same room and physical pixel layout. The BLE scheduler reported LunaLight connected.
