ScreenGlow @VERSION@ for Windows x64

No installer and no administrator rights: extract the ZIP to any folder you
can write to (Documents, another drive, a USB drive, a path with spaces) and
open screenglow.exe. screenglow-cli.exe is the console entry point for
diagnostics. Nothing is written next to the program. Requires x64 Windows 10
version 2004 or later, a compatible graphics driver and Bluetooth LE for
physical lights.

Settings, state, logs, credentials and downloaded updates live in
%LOCALAPPDATA%\ScreenGlow\.

Settings -> Software Updates checks the official GitHub releases, verifies the
signed release manifest and SHA-256 of every file, and replaces only the files
listed here when you choose Update & Restart (an updater copy outside this
folder swaps the files after ScreenGlow exits). If this folder is read-only,
update by extracting the new ZIP yourself. Settings -> Startup & Behavior turns
login autostart on or off.

To remove ScreenGlow: turn off login autostart, quit from the tray, delete
this folder, and optionally delete %LOCALAPPDATA%\ScreenGlow.

See LICENSE.txt and THIRD_PARTY_NOTICES.txt; BUILD_INFO.txt names the source
commit and toolchain.

License: GNU General Public License version 3 only (LICENSE.txt). The
complete corresponding source is the v@VERSION@ tag of
https://github.com/Patternity/ScreenGlow with the dependencies pinned in its
Cargo.lock (crates.io and https://github.com/Patternity/sglp). Official
releases are published only at
https://github.com/Patternity/ScreenGlow/releases
