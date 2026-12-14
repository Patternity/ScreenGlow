# Installer-free distribution, persistent storage and system startup

Stage 2026-12-14, branch `startup-and-storage` (from `ed8ed12`). User-facing documentation is in
[INSTALLATION_FREE_USAGE.md](../../INSTALLATION_FREE_USAGE.md), manual checks in
[STARTUP_AND_STORAGE_ACCEPTANCE.md](STARTUP_AND_STORAGE_ACCEPTANCE.md), and the design summary in
[ARCHITECTURE.md](../../ARCHITECTURE.md#stage-2026-12-14-storage-startup-and-single-instance).

## Starting point

The work began at `ed8ed12` with a clean working tree. No other agent was active in the tree: the Codex
app-server was idle in another directory, with no session that day.

Facts established from the source code before the changes:

- The configuration was `$XDG_CONFIG_HOME/screenglow-rs/config.json` (`%LOCALAPPDATA%\screenglow-rs\` on
  Windows), with version backups next to it.
- `logging.rs` resolved logs separately (`$XDG_STATE_HOME/screenglow-rs/logs`).
- The SGLP token was `screenglow-rs/sglp-token`.
- The fallback chains could end in a relative `.config` or the temporary directory.
- No single-instance mechanism existed, and SGLP provider activation was unused.
- The driver powered a lamp on when the first multi-point frame arrived unless an explicit power-off request
  existed in the same session.

## Storage

- `core::config::paths::ConfigPaths` is the only place that names files. It covers configuration, backups,
  state, logs, credentials, data, cache, runtime, Python import, legacy and profile.
- Linux follows the XDG specification. Relative or empty variables are ignored with a warning; `HOME` falls
  back to the password database.
- Windows uses one `%LOCALAPPDATA%\ScreenGlow` root resolved with `SHGetKnownFolderPath(FOLDERID_LocalAppData)`.
- macOS paths are resolved and tested as a layout only.
- `--config-root` keeps the previous meaning of an isolated root, now `<root>/screenglow/…`, and has the
  highest priority.
- Directories are created on demand (0700 on Unix). `data` and `cache` are reserved and not created.
- Logs keep the 2 MiB × 3 rotation and are now 0600.
- `state/state.json` (versioned, atomic, recoverable) holds only the last chosen lighting state and the
  devices explicitly switched off. A file written by a newer build is never overwritten.

## Migration

`migrate_legacy` copies `screenglow-rs/config.json` and its backups (`config.vN[.M].json`,
`config.json.invalid[.N]`) once:

- Bytes, Unix permissions and modification time are preserved.
- Every file goes through a temporary file and a rename; `config.json` is written last.
- The legacy directory is never changed or deleted.
- An existing canonical configuration is never overwritten or merged.
- A failed copy keeps the legacy file active for the session with a message, so the room never disappears.

The SGLP token is adopted into `credentials/` only if the legacy file is private. The legacy file stays.

Results:

- Verified on isolated copies of the real configuration: an override profile, a sandboxed standard profile
  on Linux, and the Windows build under Proton.
- Identical `config.json` bytes, preserved backups, an untouched legacy folder.
- An idempotent second start.

## Credential protection

**Linux.** `credentials/` is 0700 and owned by the user; a group- or world-accessible directory is
tightened. The token is 0600. It is written through a unique `tempfile` and an atomic `persist`.

**Windows.**

- `credentials\` receives a protected DACL with one inheritable entry for the current user's SID
  (`SetEntriesInAclW` + `SetNamedSecurityInfoW` with `PROTECTED_DACL_SECURITY_INFORMATION`).
- The token file's DACL is verified after every write and before every read with
  `GetNamedSecurityInfoW`/`GetAce`/`EqualSid`. Allow entries may name only the user, LocalSystem or
  BUILTIN\Administrators, as in Win32-OpenSSH.
- Otherwise ScreenGlow restricts the file and checks again. If that still fails, it refuses to use the
  token (fail closed).

The token format, the SGLP wire protocol and `sglp_discovery::read_token_file` are unchanged.

## Autostart and startup behavior

- **Linux:** `$XDG_CONFIG_HOME/autostart/screenglow.desktop`.
  - `Exec` uses an absolute path with Desktop Entry quoting, `%%` and string escaping, and round-trips
    for spaces, `"`, `` ` ``, `$`, `\`, `%` and Cyrillic.
  - The entry also carries `TryExec` and the `X-ScreenGlow-Autostart=true` ownership mark.
  - `Hidden=true` and `X-GNOME-Autostart-enabled=false` are read as "disabled by the desktop".
- **Windows:** HKCU `…\CurrentVersion\Run` value `ScreenGlow` = `"…\screenglow.exe" --autostart`.
  - Only the GUI executable is registered, even when the request comes from `screenglow-cli`.
  - The command is limited to 260 characters.
  - `StartupApproved\Run` with an odd first byte counts as disabled.
- The switch shows the registration read back from the system. The configuration keeps only
  `launch_at_login` as the user's intent.
- A foreign same-named entry is never changed.
- A disabled entry is never re-enabled automatically.
- A stale executable is reported at startup and repaired in place by an explicit **Repair**.
- Override profiles cannot register autostart.
- Autostart is off by default and was never enabled for the user.
- **Start minimized** applies to `--autostart` launches.
  - The window is created inactive.
  - If the tray host appears later (`ksni` `assume_sni_available`), the window first stays minimized and
    then hides to the tray.
- **Lighting on startup** offers Restore, Start or Stop (default Stop); `--start` wins. Headless runs use
  only `--start`.
- Power intent: explicit power requests are recorded. At startup the devices the user switched off are
  latched with `DeviceOutput::latch_power`. No command is sent, and frames are withheld until an explicit
  request. Powering lights with lighting stopped never starts capture.

## Single instance

- `File::try_lock` on `instance-<FNV-1a of the configuration path>.lock`.
  - Location: `$XDG_RUNTIME_DIR/screenglow/` (also for override profiles, keyed by profile), the state
    folder without a runtime directory, and `state\` on Windows.
  - The claim comes before logging, migration and device access. The lock file is never deleted.
- **Activation:** a Unix socket (0700 directory, removed on exit) or the session-local event
  `Local\ScreenGlow-<key>-activate` with `AllowSetForegroundWindow`.
- **Second launches:** a manual launch shows the window; `--autostart` and `--tray` exit quietly; headless
  exits with code 1.
- Only the lock holder connects to BLE lamps. Moved executables share the key, and isolated profiles stay
  independent.
- SGLP provider activation (`SGLP_LAUNCH_ORIGIN`) is still not implemented (Background Mode). When it is
  added, it must use the non-focusing hand-over path.

## Verification

| Check | Result |
| --- | --- |
| `cargo fmt --check` | ok |
| Strict Clippy, Linux, workspace, all targets and features | clean |
| Strict Clippy, `x86_64-pc-windows-msvc`, workspace, all targets | clean |
| Linux workspace tests | 226 passed, 0 failed, 2 ignored ([log](../results/startup-storage/linux-verification.txt)) |
| Python reference vectors | 53 deterministic cases; fixture SHA-256 `3764efcb…212a` matches |
| Windows tests under Proton 11 (**not native acceptance**) | App 36 passed (single instance, named-event activation, Run key format), plus the opt-in Run key round trip in a disposable Wine prefix. Core 61 passed (paths, migration, state). SGLP credential 2 and SGLP loopback 9 failed by design: Wine keeps an inherited `Everyone` read entry and ignores protected DACLs, so the token is refused ([log](../results/startup-storage/windows-proton-tests.txt)) |
| Windows release under Proton | Known Folder path, migration from `screenglow-rs`, idempotent restart, second headless instance refused (exit 1) ([log](../results/startup-storage/windows-proton-storage.txt)) |
| Linux GUI on private Xvfb | Restore started lighting. One emulated light stayed latched off. A second manual launch activated the window; `--autostart` exited quietly; headless exited 1 ([log](../results/startup-storage/linux-single-instance.txt)) |
| Linux standard profile, sandboxed HOME | Real configuration copy migrated, stale autostart entry reported and left unchanged, no empty folders ([log](../results/startup-storage/linux-standard-sandbox.txt)) |

New automated tests:

- **Paths:** defaults, XDG overrides, empty and relative variables, missing HOME, Unicode and spaces,
  Windows and macOS layouts, override isolation, profile keys, private directories.
- **Migration:** copy, backups, legacy kept, permissions, idempotency, no overwrite, interrupted copy,
  failure, load of the migrated room.
- **Credentials:** permissions, rotation, adoption, untrusted legacy token.
- **State:** round trip, recovery, newer version.
- **Power latch:** engine and driver.
- **Autostart:** Exec escaping, desktop entry lifecycle, foreign and disabled entries, stale path, Run key
  format, `StartupApproved`, ownership policy.
- **Single instance:** claim, release, activation.
- **Startup policy.**
- **Installer-free relocation:** a read-only directory with spaces and Cyrillic, a different working
  directory, a move; nothing is written next to the program and settings are kept.

## Native platform limitations and pending acceptance

- Native Windows has not been run.
  - Pending: protected DACL application and verification on NTFS (`icacls`), the Run key at a real logon,
    Task Manager disable detection, foreground hand-over, Known Folder redirection (OneDrive or folder
    redirection), and tray hide at logon.
  - Under Wine, Game Integration cannot create a token by design.
- On Linux, login autostart, start minimized with a late AppIndicator host, and second-launch activation
  on the real GNOME session were not exercised. The live desktop was not used for test windows. The bare
  Xvfb has no window manager, so minimization is not observable there.
- macOS has a path layout only. No backend, autostart or verification exists.
- A Unix activation socket needs a path under 108 bytes. The usual `/run/user/<uid>` works. A very long
  `XDG_RUNTIME_DIR` or state path disables only activation (logged), not the lock.
- Window placement and the last selected object are not persisted. The inspector visibility stays in the
  configuration, as before.
- Older builds keep writing to `screenglow-rs`. After migration their changes are not imported, and
  **Settings → Storage** notes the unused folder.

## Commits

| Commit | Content |
| --- | --- |
| `b389097` | Centralized paths, legacy migration, private credential folder, Storage settings, log location |
| `0622049` | Windows credential DACL verification (user, SYSTEM, Administrators) |
| `6130547` | Autostart, single instance, startup lighting, power latch, Startup & Behavior settings |
| `4a01f02` | Relocation regression test |
| docs commit | This report, usage, acceptance checklist, README, ARCHITECTURE, handoff, build manifest, evidence |

Nothing was pushed. The branch is not merged into `main`.

## Builds

Built from `6130547` (application sources identical to the documentation commit) with Rust 1.97.1. Paths
and SHA-256 hashes are in [BUILD_MANIFEST.md](DEVELOPMENT_BUILD_MANIFEST.md). The previous `dist/linux-x86_64`,
`dist/windows-x86_64` and ZIP were moved to `dist/development-ed8ed12/`. The Windows ZIP was also copied to
`~/common/ScreenGlow-windows-x86_64.zip`.
