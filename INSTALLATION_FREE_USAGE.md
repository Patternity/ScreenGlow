# Installer-free use, storage locations and startup

ScreenGlow is a self-contained desktop application. It needs no installer, no administrator
or root rights, no system service and no registered components. Unpack it and run it.

## Running from any folder

1. Unpack the Linux folder or the Windows ZIP anywhere you can read: your home folder,
   another disk, an applications folder, an external drive, or a path with spaces or
   non-Latin characters. The folder may be read-only.
2. Start `screenglow` (Linux, X11 session) or `screenglow.exe` (Windows).
   `screenglow-cli` is the console entry point for diagnostics and headless runs.
3. ScreenGlow never writes next to the executable and never depends on the working directory.
   You can move or replace the program at any time: settings stay in the per-user locations below.

## Where ScreenGlow keeps its files

**Settings → Storage** shows the locations this instance actually uses. It has buttons that
open the configuration and log folders in the system file manager.

| Purpose | Linux (XDG Base Directory) | Windows | macOS (future, not implemented) |
| --- | --- | --- | --- |
| Configuration `config.json` | `$XDG_CONFIG_HOME/screenglow/` (`~/.config/screenglow/`) | `%LOCALAPPDATA%\ScreenGlow\` | `~/Library/Application Support/ScreenGlow/` |
| Configuration backups | `…/screenglow/backups/` | `…\ScreenGlow\backups\` | `…/ScreenGlow/backups/` |
| Application state `state.json` | `$XDG_STATE_HOME/screenglow/` (`~/.local/state/screenglow/`) | `…\ScreenGlow\state\` | `…/ScreenGlow/state/` |
| Logs (2 MiB, two old files kept) | `$XDG_STATE_HOME/screenglow/logs/` | `…\ScreenGlow\logs\` | `~/Library/Logs/ScreenGlow/` |
| SGLP pairing token | `$XDG_STATE_HOME/screenglow/credentials/sglp-token` | `…\ScreenGlow\credentials\sglp-token` | `…/ScreenGlow/credentials/` |
| Application data (reserved) | `$XDG_DATA_HOME/screenglow/` | `…\ScreenGlow\data\` | `…/ScreenGlow/data/` |
| Cache (reserved, disposable) | `$XDG_CACHE_HOME/screenglow/` | `…\ScreenGlow\cache\` | `~/Library/Caches/ScreenGlow/` |
| Single-instance lock | `$XDG_RUNTIME_DIR/screenglow/` (state folder without it) | `…\ScreenGlow\state\` | — |

Notes:

- **Linux.** Empty, unset or relative XDG variables are ignored as the XDG specification requires
  (a warning names them) and the defaults apply. If `HOME` is unset, the password database is used.
  Directories ScreenGlow creates are `0700`; `config.json`, `state.json`, logs and the token are `0600`.
  Existing folders keep their permissions. `~/.config/screenglow/` may also hold the Python reference's
  `room.json`. The two files never overwrite each other.
- **Windows.** The Local AppData folder comes from the Known Folder API (`FOLDERID_LocalAppData`), with
  `%LOCALAPPDATA%` and the profile's `AppData\Local` as fallbacks. Nothing is written to Program Files, the
  executable's folder or `HKEY_LOCAL_MACHINE`. The registry holds only the optional autostart value.
- **Created on demand.** A folder is created only when something is stored in it. `data` and `cache` are
  reserved for future subsystems and are not created today.
- **What is not stored.** Captured frames, window handles, SGLP sessions, interpolated colors, device queues
  and event instances are never written. The configuration is saved 350 ms after an edit, never per frame.
  `state.json` changes only when you start or stop lighting or switch a light's power.
- **Deleting state or cache** never loses settings. Without `state.json`, lighting starts stopped and no
  light is remembered as switched off.

## Explicit profile override

`--config-root <DIR>` places every file of an isolated profile below `<DIR>/screenglow/`
(`config.json`, `backups`, `state`, `logs`, `credentials`, `cache`, `data`). The override takes precedence
over the XDG variables and Known Folder locations. It is meant for development, automated tests,
demonstrations and diagnostics. An older build's `<DIR>/screenglow-rs/config.json` is migrated like the
standard one.

Its single-instance lock is kept in the session runtime folder, keyed by the profile. Login autostart cannot
be configured from an override profile, so a test profile can never become the login profile. An override
profile never registers the application menu entry either. Normal
launches and login launches never use an override.

Priority: `--config-root` > platform locations (XDG variables or the Known Folder) > defaults.

## Migration from `screenglow-rs`

Builds before this one stored settings in `~/.config/screenglow-rs/` (`%LOCALAPPDATA%\screenglow-rs\` on
Windows). On the first start without a canonical `config.json`, ScreenGlow migrates them:

1. `config.json` is **copied** to the new configuration folder unchanged. Schema version, room geometry,
   virtual displays and source bindings, device identities, pixel layout, Glow Events, SGLP settings and
   permissions, and interface preferences are copied byte for byte. File permissions and modification time
   are kept. An older format version is then migrated by the usual versioned loader, which keeps
   `backups/config.vN.json`.
2. Existing backups (`config.vN.json`, `config.vN.M.json`, `config.json.invalid[.N]`) are copied to `backups/`.
3. The SGLP pairing token is copied into the private credential folder if the old file was private. Clients
   that still read the old token file keep working until the token is rotated.
4. The old folder is **never deleted or changed**. Older builds keep using it.

The migration is idempotent. Once the new `config.json` exists, the old folder is no longer read and is never
merged. If the copy fails, `config.json` is written last, so an interrupted migration is repeated at the next
start. ScreenGlow then uses the old file for that session, with a message. It never silently falls back to an
empty room. **Settings → Storage** mentions an old folder that is no longer used.

The logs of older builds stay in `~/.local/state/screenglow-rs/logs/` (`%LOCALAPPDATA%\screenglow-rs\logs\`).

## Startup & Behavior

**Settings → Startup & Behavior** controls:

- **Launch ScreenGlow at system startup**: off by default and never turned on automatically.
  - *Linux:* `$XDG_CONFIG_HOME/autostart/screenglow.desktop` with `Exec="<absolute path>" --autostart`,
    quoted and escaped per the Desktop Entry Specification (field codes disabled), `TryExec` and the
    `X-ScreenGlow-Autostart` mark.
  - *Windows:* the `ScreenGlow` value under `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run`
    with `"<path>\screenglow.exe" --autostart`. Only the GUI executable is registered, and the command must
    stay within 260 characters.
  - The switch shows the actual registration read from the system. ScreenGlow changes only an entry it
    created; an entry of the same name from another program is reported and left alone.
  - An entry disabled in the desktop or Windows startup settings is reported as disabled and never re-enabled
    behind your back. On Windows, enable it in Task Manager → Startup apps.
  - If you move the program, ScreenGlow reports at the next start that the entry starts the old path.
    **Repair** rewrites the same entry, so there is never a duplicate.
- **Start minimized to system tray** applies to login launches. Opening ScreenGlow yourself always shows the
  window, and `--tray` keeps its meaning. If the desktop's tray starts later than ScreenGlow, the window stays
  minimized and moves to the tray when the tray appears. A login launch never takes focus.
- **Lighting on startup**: *Restore previous lighting state*, *Start lighting automatically* or *Keep lighting
  stopped* (default). `--start` always starts lighting. Headless runs start lighting only with `--start`.

Restarting never powers on a light you switched off. ScreenGlow remembers explicit power-off requests and
holds the light dark without sending it any command until you switch it on again. Powering lights with
lighting stopped never starts screen capture. The selected base and lighting source, image sources and
fallbacks are restored from the configuration. Window pins are never restored as live handles.

## Application icon and menu entry

The supplied ScreenGlow icon is compiled into the executables, so no icon file ships next to the program
and an update, a rollback or a move never loses it.

- **Linux.** Each start of the ScreenGlow window with the standard profile registers it for the current user,
  without administrator rights: `$XDG_DATA_HOME/applications/screenglow.desktop`
  (`~/.local/share/applications/`) and the icon as `$XDG_DATA_HOME/icons/hicolor/<size>/apps/screenglow.png`
  (16 to 512 pixels). The application menu, GNOME's dock and the window switcher then show ScreenGlow with its
  icon and associate the running window with the entry (`StartupWMClass` is the executable's file name, which
  X11 uses as the window class). Files that already match are not rewritten.
  - The entry starts the executable that actually runs (`Exec`, quoted per the Desktop Entry Specification,
    and `TryExec`). After you move the program, the next start from the new place rewrites the entry; until
    then the desktop hides the entry whose executable is gone. An update replaces the executable in place,
    so the entry stays valid.
  - The menu entry and login autostart are independent: registering one never creates, changes or removes
    the other.
  - `screenglow --remove-launcher` removes the entry and its icons and remembers that choice
    (`$XDG_STATE_HOME/screenglow/launcher-removed`); `screenglow --install-launcher` adds them again. An entry
    of the same name from another program (one without the `X-ScreenGlow-Launcher` mark) is left alone.
  - Headless runs and `--config-root` profiles never register anything.
- **Windows.** `screenglow.exe` carries the multi-resolution icon (16 to 256 pixels) as its icon resource:
  Explorer, the taskbar, pinned shortcuts and the notification area use it, and the window icon is scaled for
  the display's DPI. `screenglow-cli.exe` keeps no icon resource. ScreenGlow creates no Start menu shortcut
  (there is no installer); pin `screenglow.exe` to Start or the taskbar if you like.

## One ScreenGlow at a time

A profile is served by one process. Only that process connects to Bluetooth lights, so two ordinary instances
never fight over one lamp. Starting ScreenGlow again:

- **manually** brings the running window to the front, from the tray too;
- **at login**, with `--tray` or `--autostart`, exits quietly without taking focus;
- **headless** exits with code 1.

The lock is released by the operating system when the process ends, even after a crash. Launches from a moved
executable find the same instance because the key is the configuration file. Isolated `--config-root`
profiles run independently.

## Removing ScreenGlow

1. Turn off **Launch ScreenGlow at system startup** (or delete `~/.config/autostart/screenglow.desktop`,
   respectively the `ScreenGlow` Run value).
2. On Linux, run `screenglow --remove-launcher` to remove the application menu entry and its icons (or
   delete `~/.local/share/applications/screenglow.desktop` and
   `~/.local/share/icons/hicolor/*/apps/screenglow.png`).
3. Quit ScreenGlow from the tray menu or window.
4. Delete the program folder. This never deletes settings.
5. Optionally delete your data:
   - Linux: `~/.config/screenglow/config.json` and `backups/` (keep `room.json` if you use the Python
     reference), `~/.local/state/screenglow/`, and the old `~/.config/screenglow-rs/` and
     `~/.local/state/screenglow-rs/`.
   - Windows: `%LOCALAPPDATA%\ScreenGlow\` and the old `%LOCALAPPDATA%\screenglow-rs\`.

ScreenGlow itself never deletes configuration, backups or old folders.
