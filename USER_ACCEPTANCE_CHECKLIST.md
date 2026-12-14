# User acceptance checklist

Short visual checks that need a person, a real LunaLight or real Windows. Everything else was
verified automatically (see [UX_REDESIGN_REPORT.md](UX_REDESIGN_REPORT.md)). Storage, login
autostart, single-instance and startup checks are in
[STARTUP_AND_STORAGE_ACCEPTANCE.md](STARTUP_AND_STORAGE_ACCEPTANCE.md).

Before starting: at the end of the session the lamp could not be reached for the power-off
command (it was not advertising; see FINAL_SESSION_REPORT.md, section 7). If it is on or
connected elsewhere, disconnect it from the other device first. When ScreenGlow sends the
first picture it wakes a lamp that reports itself off; **Room → select the light → Power
on/off** works while lighting runs.

## Linux, real LunaLight

1. Start ScreenGlow. Your room opens as before; your existing configuration was upgraded to
   format 2 and the original kept as `~/.config/screenglow/backups/config.v1.json`.
2. Select the LunaLight. Check the side view under the plan: lines should be level.
3. **Calibrate → Horizontal color bands → Start calibration**, tick **Send calibration
   colors to the lights** (lighting must be running). The lamp should show red at the top
   through magenta at the bottom.
4. Drag the lamp closer to and farther from the display on the plan. The band order and the
   position of the colors along the lamp must not move.
5. Use **Height above floor** (+5 cm/−5 cm several times): the colors should slide along the
   lamp. Then **Reset alignment**.
6. Try **Vertical color bands** and move the lamp left and right of the display: it should
   take the color of the nearest third.
7. **Finish calibration**: the live screen light returns.
8. **Glow Events → Warning**: the saved mask `pixels:16,17` (if you had it) shows on the
   slider; press **Test Event**: only those points light up.
9. Drag the slider handles to the top two points, choose **Highlight**, 100 %, 2 s, **Test
   Event**: the top of the lamp holds the color for about 2 s without flicker and returns to
   the screen color. Press **Save** if you like it.
10. Copy a HEX color or `pixels:16,17` from another application and paste it with Ctrl+V into
    the HEX field / Advanced → Point mask; copy a value out with Ctrl+C.

11. **Settings → Lighting**: move **Color vibrance** and **Shadow depth** while a video
    plays; the lamp changes immediately without a restart. Tick **Natural colors (A/B)** to
    compare with the old look. White/gray scenes stay neutral; dark scenes are not lifted.
    *(Done 2026-12-12: approved, kept at 100 % / 100 %.)*
12. Minimize the window: it disappears into the tray. Click the tray icon: it comes back.
    The tray menu starts/stops lighting and quits. **Settings → Startup & Behavior → Close button hides
    to the tray** makes the close button hide too. `screenglow --tray` starts hidden.

## Windows (real machine)

1. Extract `dist/windows-x86_64.zip` (check `windows-x86_64.zip.sha256`). Double-click
   `screenglow.exe`: **no console window** should appear.
2. Room: long monitor identifiers must not appear as titles or overlap the toolbar; displays
   show as `Display N` or the monitor name. Rename one if you like.
3. Clipboard: copy text from another program (for example `pixels:16,17` or a HEX color) and
   paste with Ctrl+V into ScreenGlow; copy from ScreenGlow into Notepad with Ctrl+C.
4. In PowerShell: `.\screenglow-cli.exe --headless --no-bluetooth --seconds 5 --metrics`
   prints metrics and returns to the prompt; `echo $LASTEXITCODE` prints `0`. Ctrl+C during
   `.\screenglow-cli.exe --headless --no-bluetooth` stops it cleanly.
5. The log exists at `%LOCALAPPDATA%\ScreenGlow\logs\screenglow.log`.
6. Repeat steps 3–9 of the Linux list with the lamp on Windows.
7. Check that the interface is dark (not light) with the Windows light theme enabled.
8. Tray: minimizing hides the window and a ScreenGlow icon appears in the notification area
   (it may be under the ^ overflow arrow). Left click shows/hides the window; right click
   opens Show/Hide, Start/Stop lighting and Quit. `.\screenglow.exe --tray` starts hidden.
   Quit from the tray menu while hidden: the icon disappears and the process exits.
9. **Settings → Lighting → Color vibrance / Shadow depth** with the lamp: the light changes
   live, as on Linux.

Report anything that differs; the expected behavior of each step is described in
[SPATIAL_PROJECTION.md](SPATIAL_PROJECTION.md) and [UX_REDESIGN_REPORT.md](UX_REDESIGN_REPORT.md).
