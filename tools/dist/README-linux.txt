ScreenGlow @VERSION@ for Linux x86_64

No installation: unpack this folder anywhere you like (home directory, another
disk, an external drive, a path with spaces or a read-only location) and run
./screenglow in an X11 session. ./screenglow-cli is the console entry point
for diagnostics and headless runs. Nothing is written next to the program.

Settings:  ${XDG_CONFIG_HOME:-~/.config}/screenglow/config.json
State:     ${XDG_STATE_HOME:-~/.local/state}/screenglow/ (logs/, credentials/, updates/)

The first start adds ScreenGlow with its icon to your application menu, for
your user only: ~/.local/share/applications/screenglow.desktop and icons in
~/.local/share/icons/hicolor. After moving this folder, start ScreenGlow once
from the new place to update the entry. ./screenglow --remove-launcher removes
the entry and keeps it removed; --install-launcher adds it again. The menu
entry never turns on login autostart.

Settings -> Software Updates checks the official GitHub releases, verifies the
signed release manifest and SHA-256 of every file, and replaces only the files
listed here when you choose Update & Restart. Settings -> Startup & Behavior
turns login autostart on or off.

To remove ScreenGlow: turn off login autostart, run ./screenglow
--remove-launcher, quit from the tray, delete this folder, and optionally
delete the settings and state folders above.

Requires BlueZ for real BLE devices, PipeWire tools for playback audio and an
XComposite-capable server for individual windows. See LICENSE.txt and
THIRD_PARTY_NOTICES.txt; BUILD_INFO.txt names the source commit and toolchain.

License: GNU General Public License version 3 only (LICENSE.txt). The
complete corresponding source is the v@VERSION@ tag of
https://github.com/Patternity/ScreenGlow with the dependencies pinned in its
Cargo.lock (crates.io and https://github.com/Patternity/sglp). Official
releases are published only at
https://github.com/Patternity/ScreenGlow/releases
