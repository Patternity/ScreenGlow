# Application icon integration

Date: 2026-12-15. Branch: `minimal-controls-and-presets` (continued from `b92aa4f`, the persistent presets
milestone). The supplied ScreenGlow artwork is now the application icon on Linux and Windows: window,
taskbar and dock, application menu, system tray and the Windows executable. The artwork was used as
supplied: nothing was regenerated, recolored or redrawn, and there is no monochrome variant.

## Integrated assets

`ScreenGlow-icons.zip` was unpacked into a scratch directory and inspected; the archive itself is not
committed. The original `screenglow.png` and the ZIP stay untouched and untracked in the project root.

| File in `assets/icons/` | Content | SHA-256 |
| --- | --- | --- |
| `screenglow.png` | Original artwork, 1254 × 1254 RGBA, byte-identical copy of the supplied file | `fac79c90…45cc` |
| `screenglow-16.png` … `screenglow-512.png` | Supplied renditions 16, 22, 24, 32, 48, 64, 96, 128, 256, 512 px, RGBA | see below |
| `screenglow.ico` | Supplied multi-resolution icon: 16, 24, 32, 48, 64, 128, 256 px, 32 bpp, PNG-compressed | `1185004c…8045` |

Checks: every PNG is 8-bit RGBA, square, of its nominal size, with transparent corners (8–13 % fully
transparent pixels). The archive's `screenglow-master.png` has the same pixels as the original
`screenglow.png` (different encoding), so only the original was kept. The artwork's tile is 99 % opaque
(alpha 253) and the 16 px rendition has one corner pixel with alpha 1; both are properties of the supplied
artwork and were kept.

Full hashes: 16 `31d25f4e…98f0`, 22 `373863d3…8a75`, 24 `641140c8…03b2`, 32 `e894561d…e087`,
48 `c2837ae6…cff1`, 64 `dc72ec89…f757`, 96 `3000d22c…09cf`, 128 `18c20909…b4b6`, 256 `29d4ae47…7587`,
512 `1246a4c7…408f` (run `sha256sum assets/icons/*` for the complete values).

All renditions are compiled into the executables with `include_bytes!` (`crates/screenglow-app/src/icon.rs`).
The program needs no icon file at run time and ships no new distribution file.

## Linux integration

- **Window icon.** `ViewportBuilder::with_icon` receives the supplied 256 px rendition, decoded with eframe's
  PNG loader. X11 publishes it as `_NET_WM_ICON` (verified pixel-identical to `screenglow-256.png`).
- **Application identity.** The window class is `WM_CLASS = "screenglow", "screenglow"`, which winit derives
  from the program name. The desktop file ID and the theme icon name are both `screenglow`, and the entry sets
  `StartupWMClass` to the executable's file name. GNOME Shell therefore matches the window to the entry
  through `StartupWMClass` and through the desktop ID. The dock, the window switcher and the taskbar show the
  ScreenGlow entry and its icon. `with_app_id("screenglow")` is also set; X11 does not use it, and it is
  ready for a Wayland backend.
- **Application menu.** A user-local Desktop Entry plus hicolor icons; see "Desktop launcher registration".
- **System tray.** The existing StatusNotifierItem (`ksni`) now offers six pixmaps: the supplied 16, 22, 24,
  32, 48 and 64 px renditions, converted to ARGB32 in network byte order. The host picks the closest size. The
  previous procedurally drawn icon (`tray::icon_rgba`) is removed.

## Windows integration

- **Executable resource.** `crates/screenglow-app/build.rs` converts `assets/icons/screenglow.ico` into a
  Win32 `.res` file (`build/windows_icon.rs`). Each of the seven images becomes `RT_ICON` 1–7, unchanged
  (PNG stays PNG), and the directory becomes `RT_GROUP_ICON` 1 (language-neutral). The `.res` file is passed
  only to the `screenglow` binary (`cargo:rustc-link-arg-bin=screenglow=…`). MSVC `link.exe` and `lld-link`
  both accept `.res` inputs. The cargo-xwin cross toolchain therefore needs no `rc.exe` or `llvm-rc`, and no
  new crate or tool was added. Non-MSVC Windows targets get a build warning and no resource.
- **GUI and CLI stay distinct.** `screenglow.exe` keeps the GUI subsystem and carries the icon.
  `screenglow-cli.exe` keeps the console subsystem and has no icon resource (verified from the PE headers).
- **Explorer and pinned shortcuts** use icon group 1, the first and only group, so they show the ICO's own
  renditions.
- **Window and taskbar.** eframe sets `ICON_SMALL` and `ICON_BIG` from the 256 px rendition, resampled
  (Lanczos3) to the system metrics of the current DPI. Under Proton these are 16 × 16 and 32 × 32.
- **System tray.** `tray-icon` loads `Icon::from_resource(1)` at the notification-area size of the current
  DPI. In `screenglow-cli.exe`, which has no resource, it falls back to the embedded 32 px PNG and logs this
  at info level.
- No installer, Start menu shortcut, credential ACL or Run-key change was introduced.

## Desktop launcher registration (Linux)

Module `crates/screenglow-app/src/launcher.rs`:

- **When.** Each time the window opens with the standard profile, a background thread registers the
  launcher without delaying the UI. Headless runs, `--config-root` profiles, `--update-self-test` and the
  updater (`--apply-update`) never register.
- **Where.** `$XDG_DATA_HOME/applications/screenglow.desktop` (default `~/.local/share/applications/`) and
  `$XDG_DATA_HOME/icons/hicolor/<N>x<N>/apps/screenglow.png` for all ten supplied sizes. The XDG
  handling is reused from `BaseDirectories` (an unset, empty or relative `XDG_DATA_HOME` falls back to
  `~/.local/share`). No sudo or system directory is involved.
- **Entry.** `Type=Application`, `Name=ScreenGlow`, `GenericName`, `Comment`, `Exec` (the absolute path,
  quoted and `%`-escaped with the existing autostart helpers), `TryExec`, `Icon=screenglow`,
  `Categories=Utility;`, `Keywords`, `StartupWMClass=<executable file name>`, `SingleMainWindow=true` and the
  ownership mark `X-ScreenGlow-Launcher=true`. `desktop-file-validate` accepts it.
- **Which executable.** `autostart::gui_executable()` is reused. It returns the running desktop executable,
  or the `screenglow` next to `screenglow-cli`, so the entry never starts the console tool. A deleted or
  replaced running executable is reported instead of registered.
- **Idempotent and atomic.** Files are written only when their content differs, each through a temporary
  file and `rename`. When an icon changes, the hicolor directory's modification time is refreshed, so GTK
  ignores an outdated `icon-theme.cache`, as `xdg-icon-resource` does.
- **Ownership.** A `screenglow.desktop` without the mark belongs to someone else. ScreenGlow never changes it,
  and then installs no icons.
- **Opt-out.** `screenglow --remove-launcher` deletes ScreenGlow's entry and icons and writes
  `$XDG_STATE_HOME/screenglow/launcher-removed`, so later starts do not restore them.
  `screenglow --install-launcher` registers again and clears that marker. An icon file is removed without an
  owned entry only when it is byte-identical to ScreenGlow's. Both options refuse `--config-root`; on
  Windows they report that the launcher is Linux-only. There is no new permanent UI control.
- **Independent of autostart.** The launcher never reads or writes `~/.config/autostart`, and autostart code is
  unchanged except that two Desktop Entry quoting helpers became crate-visible for reuse. Registering the
  launcher never enables login autostart (verified: no autostart directory appears in the sandbox).

## Executable relocation

- The entry always names the executable that actually runs. After the program folder moves, the next start
  from the new place rewrites `Exec`, `TryExec` and `StartupWMClass` (verified with a move to
  `Moved/ScreenGlow-x86_64/`). Until then the desktop hides the entry, because its `TryExec` target is gone.
- Renaming the executable keeps the window associated: `StartupWMClass` follows the file name.
- Windows needs nothing: the icon lives inside `screenglow.exe`. The tray, window and Explorer icons move
  with it.
- Login autostart keeps its existing behaviour: a stale path is reported and repaired on request.

## Software update compatibility

- No update code changed. The release package and the signed manifest list the same files as before
  (`screenglow`, `screenglow-cli`, `README.txt`, `LICENSE.txt`, `THIRD_PARTY_NOTICES.txt`, `BUILD_INFO.txt`
  and their `.exe` forms). Only the Linux README text gained the launcher paragraph.
- On Windows the icon resource is part of `screenglow.exe`, so the manifest's SHA-256 of the executable
  covers it. On Linux the theme icons are generated from the verified executable itself.
- The updater replaces the executables in place and restarts `app_dir/screenglow --update-confirm …`. The
  entry's path stays valid. The restarted version rewrites icons or the entry only if they differ, for
  example after new artwork. Rollback restores the previous executable at the same path. The updater copy
  (`--apply-update`) and the console self-test exit before any window opens, so a temporary updater path is
  never registered.

## Modified files

Commit `c31a8f4` (assets):
- `assets/icons/screenglow.png`, `screenglow-{16,22,24,32,48,64,96,128,256,512}.png`, `screenglow.ico` (new)

Commit `07e7b93` (window, tray, Windows resource):
- `crates/screenglow-app/build.rs` (new): embeds the icon resource into `screenglow.exe`
- `crates/screenglow-app/build/windows_icon.rs` (new): `.ico` parser and `.res` writer
- `crates/screenglow-app/src/icon.rs` (new): embedded renditions, decoding, window icon
- `crates/screenglow-app/src/tray.rs`: supplied pixmaps on Linux; resource icon with PNG fallback on
  Windows; procedural icon removed
- `crates/screenglow-app/src/lib.rs`: window icon and app ID (`window_options` only)
- `crates/screenglow-app/tests/windows_icon_resource.rs` (new): `.res` layout test (runs on every host)

Commit `b770a4f` (Linux launcher and documentation):
- `crates/screenglow-app/src/launcher.rs` (new): registration, relocation, removal, tests
- `crates/screenglow-app/src/lib.rs`: `--install-launcher` and `--remove-launcher` handling, one call in
  `run()` (`register_launcher`)
- `crates/screenglow-app/src/cli.rs`: the two options, usage text, parser test
- `crates/screenglow-app/src/autostart.rs`: visibility of `xdg::exec_value` and `xdg::escape_string`
- `crates/screenglow-app/src/icon.rs`: the hicolor rendition set
- `ARCHITECTURE.md`, `INSTALLATION_FREE_USAGE.md`, `README.md`, `tools/dist/README-linux.txt`

Report commit: this file and `docs/results/application-icon/`.

Untouched: the lighting engine, sampling, Ambilight, baking, geometry, color, capture, Bluetooth, SGLP,
compositor, scheduling, presets, control panel, power button, configuration and migration, and the update
architecture. No configuration field was added.

## Test results

**Native Linux** (this machine, X11 tools, sandboxed `HOME` and XDG directories, private Xvfb and private
session bus; the user's desktop, launcher and autostart were not touched):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets --locked` (pedantic workspace lints) | no warnings |
| `cargo test -p screenglow-app` | lib 47 passed; `relocation` 1; `updater` 5; `windows_icon_resource` 2 |
| Asset checks (unit tests and PIL) | sizes, RGBA, transparent corners, decodable |
| Window class and icon | `WM_CLASS "screenglow","screenglow"`; `_NET_WM_ICON` 256 × 256, identical to `screenglow-256.png` |
| Launcher (release build from a path with spaces and `✓`) | entry valid (`desktop-file-validate`), 10 icons byte-identical, no autostart entry |
| Relocation | entry rewritten to the moved path; `screenglow-cli` registers the desktop executable |
| Removal / reinstall | removed entry stays removed after a start; `--install-launcher` restores |
| Override profile, headless | nothing registered; `--install-launcher --config-root` refused |
| Tray (minimal StatusNotifierWatcher) | `Id=screenglow`, pixmaps 16–64 px identical to the supplied PNG files |

Logs: [linux-isolated-verification.txt](docs/results/application-icon/linux-isolated-verification.txt).

**Windows cross-compilation** (cargo-xwin, `x86_64-pc-windows-msvc`, lld-link):

- `cargo xwin clippy -p screenglow-app --all-targets`: no warnings. Release build succeeded; the only linker
  messages are the pre-existing LNK4099 notes about missing CRT PDB files.
- PE resources ([windows-resources.txt](docs/results/application-icon/windows-resources.txt)):
  `screenglow.exe` is a GUI-subsystem executable. Its `RT_GROUP_ICON` 1 lists 16–256 px, and all seven
  `RT_ICON` images are byte-identical to the ICO images. `screenglow-cli.exe` is a console-subsystem
  executable with no icon resource.

**Proton 11** (Wine, not native Windows; scratch prefix, private Xvfb;
[proton.txt](docs/results/application-icon/proton.txt)):

- `screenglow.exe` from the development build: the window carries 32 × 32 and 16 × 16 icons from the artwork.
  The tray was created from resource 1, with no fallback and no "no system tray" message. Exit code 0.
- `screenglow-cli.exe` in window mode: the expected fallback to the embedded PNG ("Resource section not
  found", error 1812). Exit code 0.
- Windows-target unit tests: lib 41 passed (1 ignored by design: the real Run-key round trip);
  `windows_icon_resource` 2 passed.

**Native Windows acceptance:** not performed (no Windows machine in this session). See the limitations.

## Development builds

Directory `dist/application-icon-b770a4f/`; earlier builds were not changed. These are development
artifacts without release signing.

| File | SHA-256 |
| --- | --- |
| `linux-x86_64/screenglow` | `41ba92ee1b2ac67ef64aae5d247f706101b0070936557b7e946639366829e0a8` |
| `linux-x86_64/screenglow-cli` | `dae3ebe875d1313b24daaee23b51f7fb2742e05f60070b8e80b28e49e735aaf7` |
| `windows-x86_64/screenglow.exe` | `f49bb43dc52d43570ca2ffb13a5e484b5489f2abe69e8baa08ee71d862328889` |
| `windows-x86_64/screenglow-cli.exe` | `40d04d9228aa83abecccc2e4471dc140988a13d85dfe6049ea0664990c69e908` |
| `ScreenGlow-windows-x86_64.zip` (both `.exe`) | `ae63cbbaa58727e31be473b1d06ab3c6a0d3df525c4a026ce5e97f462764a578` |

`SHA256SUMS` in the same directory lists these values. Size changes compared with
`dist/minimal-controls-and-presets-eecaa13/` come from the embedded renditions:

| Executable | Size change |
| --- | --- |
| Linux, each executable | +548 KB |
| `screenglow.exe` | +191 KB |
| `screenglow-cli.exe` | +64 KB |

## Signed commits

All commits are signed with the existing key `71DA2307E8C5D6D4E47784ED6E6D1E90A33D9317`. Nothing was
pushed or merged.

| Commit | Subject |
| --- | --- |
| `c31a8f40bd66632a61254c4ababc528ad46a6b8c` | Add the supplied ScreenGlow application icon artwork and its renditions |
| `07e7b93066ed470f640f005f59ecbb47e9583d01` | Use the supplied icon for the window and tray and embed it as the Windows executable icon resource |
| `b770a4f3af8cb9e59d9574cc00adba96a6ea597e` | Register a user-local Linux desktop launcher with hicolor icons that follows the running executable |
| (report commit) | Document the application icon integration, verification and development builds |

The intermediate commit `07e7b93` was checked on its own: fmt, Clippy on Linux and on the Windows target, and
the lib tests.

## Acceptance steps

1. Linux (GNOME, X11): quit the running ScreenGlow and start
   `dist/application-icon-b770a4f/linux-x86_64/screenglow`. The dock shows the new icon on a ScreenGlow entry,
   not a generic one. The Activities search and the application grid find "ScreenGlow" with the icon. The
   AppIndicator tray shows the full-color icon. Starting from the menu entry focuses the running window.
2. Linux: `~/.config/autostart` is unchanged and the Startup & Behavior switch reports the same state as
   before.
3. Windows: unpack the ZIP. Check the icon on `screenglow.exe` in Explorer, the icon on the title bar and
   taskbar at 100 % and 150 % scale, the icon in the notification area, and the pinned taskbar shortcut.

## Remaining limitations

- Native Windows was not tested. Explorer, the taskbar at real DPI scales and the real notification area are
  verified only through PE inspection and Proton. Explorer's icon cache may show the previous generic icon
  for an executable path it has seen before until it refreshes.
- GNOME Shell's window-to-entry association was verified by construction (`WM_CLASS`, desktop ID and
  `StartupWMClass` agree) and on Xvfb, not on the live GNOME session, which this session did not touch.
- X11 takes the window class from the program name. Starting the window through `screenglow-cli`, or
  through a symlink with another name, gives a class that does not match the entry. The desktop then falls
  back to the window icon, which is still ScreenGlow's.
- The Windows title-bar and taskbar icons are eframe's Lanczos resampling of the 256 px rendition. Explorer,
  pinned shortcuts and the tray use the ICO's own renditions.
- `screenglow.exe` has no `VERSIONINFO` resource (not in scope), so Task Manager and file properties show the
  file name rather than a product description.
- On Windows ScreenGlow creates no Start menu shortcut, because there is no installer.
- The menu entry follows the copy of the new build that was started last. Older builds never touch it. Manual
  edits to ScreenGlow's own entry are replaced at the next start; removing the `X-ScreenGlow-Launcher` line
  makes the entry the user's, and ScreenGlow then leaves it alone.
- With the long sandbox runtime path, the isolated tests log a pre-existing warning that a second launch
  cannot reach this window ("path must be shorter than SUN_LEN"). Normal runtime paths are unaffected.
