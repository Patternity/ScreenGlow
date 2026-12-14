# Storage, startup and single-instance acceptance

These checks need a real desktop session or native Windows. The automated coverage is listed in
[STARTUP_AND_STORAGE_REPORT.md](STARTUP_AND_STORAGE_REPORT.md). Never run them on a profile you
cannot afford to reconfigure without a backup. The migration only copies files, but keep
`~/.config/screenglow-rs/` (`%LOCALAPPDATA%\screenglow-rs\`) until you are satisfied.

## Linux (GNOME on X11)

1. **First start of this build.** Start `dist/linux-x86_64/screenglow`. The status bar says the
   configuration moved to `~/.config/screenglow`. The room, displays, the LunaLight and its
   pixel layout, the Listener Anchor, Glow Events, audio routes, Color Enhancement and Game
   Integration settings are as before. `~/.config/screenglow-rs/` is unchanged.
2. **Settings → Storage** shows `~/.config/screenglow/config.json` and
   `~/.local/state/screenglow/logs/`. **Open configuration folder** and **Open logs folder**
   open the file manager.
3. **Relocation.** Quit from the tray. Copy `dist/linux-x86_64` to a folder with spaces or
   Cyrillic letters (for example `~/Программы/Screen Glow`), optionally `chmod a-w` it, and
   start it from there. Nothing changed in your room and nothing was written into that folder.
4. **Autostart on.** **Settings → Startup & Behavior → Launch ScreenGlow at system startup**.
   The hint shows the executable path. `~/.config/autostart/screenglow.desktop` exists, and
   GNOME Tweaks → Startup Applications lists ScreenGlow.
5. **Start minimized.** Keep **Start minimized to system tray** on, pick a **Lighting on
   startup** choice, sign out and in. ScreenGlow starts without taking focus and appears in the
   tray. With the AppIndicator extension loading late, it may first appear minimized, then move
   to the tray. Lighting follows the chosen policy.
6. **Second launch.** Start ScreenGlow again from a terminal or the file manager. The running
   window comes to the front, including from the tray. No second tray icon appears, and the lamp
   stays connected once.
7. **Power latch.** Turn the LunaLight off with **Turn All Lights Off** (tray) or the object
   power action. Quit, start again and start lighting. The lamp stays off until you turn it on.
8. **Stale autostart.** Quit, move the program folder elsewhere and start the moved copy. The
   status bar reports that login autostart starts the old path. **Settings → Startup &
   Behavior → Repair** points the entry at the new copy, and still only one entry exists.
9. **Disabled by the desktop.** Disable ScreenGlow in GNOME Tweaks' startup list (or set
   `X-GNOME-Autostart-enabled=false`). ScreenGlow shows the entry as disabled and does not
   re-enable it until you turn the switch on yourself.
10. **Autostart off.** Turn the switch off. Only `screenglow.desktop` is removed; other entries
    in `~/.config/autostart/` are untouched.

## Windows 10/11 (native; Proton results do not count)

1. Extract `ScreenGlow-windows-x86_64.zip` to a folder such as `D:\Tools\Screen Glow\` or a USB
   drive and start `screenglow.exe` as a standard user. No UAC prompt appears, and no console
   window opens.
2. An earlier `%LOCALAPPDATA%\screenglow-rs\config.json` is copied to
   `%LOCALAPPDATA%\ScreenGlow\config.json` and the old folder is kept. **Settings → Storage →
   Open configuration folder** opens Explorer there.
3. **Credential protection.** Enable Game Integration once. Then run
   `icacls "%LOCALAPPDATA%\ScreenGlow\credentials\sglp-token"`: only your account is listed, with
   no inherited entries, `Users` or `Everyone`. A paired SGLP client still connects.
4. **Autostart on.** Turn on **Launch ScreenGlow at system startup**. `reg query
   HKCU\Software\Microsoft\Windows\CurrentVersion\Run /v ScreenGlow` shows
   `"…\screenglow.exe" --autostart` (the GUI executable, quoted). Task Manager → Startup apps
   lists it as enabled. Sign out and in: ScreenGlow starts in the notification area without
   taking focus.
5. **Disabled by Windows.** Disable it in Task Manager → Startup apps. ScreenGlow reports it as
   disabled and does not re-enable it.
6. **Moved executable.** Move the folder and start the moved copy. ScreenGlow reports the stale
   autostart path, and **Repair** rewrites the same value without adding a duplicate.
7. **Second launch.** Start `screenglow.exe` again: the running window comes to the front.
   `screenglow-cli.exe --headless` reports that ScreenGlow is already running and exits with
   code 1.
8. **Autostart off.** Turn the switch off. The `ScreenGlow` Run value is removed, and other Run
   values are untouched.
9. **Removal.** Quit, delete the program folder, and confirm `%LOCALAPPDATA%\ScreenGlow` still
   holds your settings. Delete it only if you want to remove them too.
